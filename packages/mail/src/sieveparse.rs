//! Read a server's Sieve script back into Clear Mail rules, so filters made in a webmail (Roundcube,
//! Plesk, Fastmail, SOGo…) show up in Clear Mail and both sides can edit the same script.
//!
//! Every `if` block that maps onto Clear Mail's rule model becomes a [`Rule`]; anything else (vacation
//! from the webmail, `elsif` chains, variables, notify…) becomes a *server rule* that keeps its
//! Sieve text verbatim (action kind `"sieve"`) and is written back unchanged.
//! Rule names come from the comment before the block: `# rule:[Name]` (Roundcube) or `# rule: Name`.
//! Disabled Roundcube rules (`if false # <test>`) come back disabled.
use crate::rules::{Action, Condition, Rule};

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Ident(String),
    Tag(String),
    Str(String),
    Num(u64),
    Sym(char),
    Comment(String),
}

/// Tokens with their byte offsets.
fn lex(src: &str) -> Vec<(Tok, usize, usize)> {
    let b = src.as_bytes();
    let mut i = 0;
    let mut out = vec![];
    while i < b.len() {
        let c = b[i];
        let start = i;
        if c.is_ascii_whitespace() {
            i += 1;
        } else if c == b'#' {
            let end = src[i..].find('\n').map(|n| i + n).unwrap_or(b.len());
            out.push((Tok::Comment(src[i + 1..end].trim().to_string()), start, end));
            i = end;
        } else if c == b'/' && b.get(i + 1) == Some(&b'*') {
            let end = src[i + 2..].find("*/").map(|n| i + 2 + n + 2).unwrap_or(b.len());
            i = end;
        } else if c == b'"' {
            let mut s = String::new();
            i += 1;
            while i < b.len() && b[i] != b'"' {
                if b[i] == b'\\' && i + 1 < b.len() {
                    i += 1;
                }
                let ch = src[i..].chars().next().unwrap();
                s.push(ch);
                i += ch.len_utf8();
            }
            i += 1;
            out.push((Tok::Str(s), start, i.min(b.len())));
        } else if src[i..].starts_with("text:") {
            // Multi-line string: up to a line holding only ".".
            let body_start = src[i..].find('\n').map(|n| i + n + 1).unwrap_or(b.len());
            let mut end = body_start;
            let mut text = String::new();
            for line in src[body_start..].split_inclusive('\n') {
                end += line.len();
                if line.trim_end_matches(['\r', '\n']) == "." {
                    break;
                }
                text.push_str(line.strip_prefix("..").map(|l| format!(".{l}")).as_deref().unwrap_or(line));
            }
            out.push((Tok::Str(text), start, end));
            i = end;
        } else if c == b':' {
            i += 1;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'-') {
                i += 1;
            }
            out.push((Tok::Tag(src[start + 1..i].to_ascii_lowercase()), start, i));
        } else if c.is_ascii_digit() {
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
            let mut n: u64 = src[start..i].parse().unwrap_or(0);
            match b.get(i).map(|x| x.to_ascii_uppercase()) {
                Some(b'K') => (n, i) = (n * 1024, i + 1),
                Some(b'M') => (n, i) = (n * 1024 * 1024, i + 1),
                Some(b'G') => (n, i) = (n * 1024 * 1024 * 1024, i + 1),
                _ => {}
            }
            out.push((Tok::Num(n), start, i));
        } else if c.is_ascii_alphabetic() || c == b'_' {
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'.' || b[i] == b'-') {
                i += 1;
            }
            out.push((Tok::Ident(src[start..i].to_ascii_lowercase()), start, i));
        } else {
            out.push((Tok::Sym(c as char), start, i + 1));
            i += 1;
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq)]
enum Arg {
    Strs(Vec<String>),
    Num(u64),
    Tag(String),
}

#[derive(Debug, Clone, PartialEq)]
struct Test {
    name: String,
    args: Vec<Arg>,
    tests: Vec<Test>,
}

#[derive(Debug, Clone)]
struct Cmd {
    name: String,
    args: Vec<Arg>,
    tests: Vec<Test>,
    block: Option<Vec<Cmd>>,
    start: usize,
    end: usize,
    /// Comments right before the command (the rule name lives there).
    comments: Vec<String>,
    /// Comment right after `if false` (a disabled Roundcube rule keeps its test there).
    disabled_test: Option<String>,
}

struct P<'a> {
    t: &'a [(Tok, usize, usize)],
    i: usize,
}

impl P<'_> {
    fn peek(&self) -> Option<&Tok> {
        self.t.get(self.i).map(|x| &x.0)
    }
    fn skip_comments(&mut self) -> Vec<String> {
        let mut c = vec![];
        while let Some(Tok::Comment(s)) = self.peek() {
            c.push(s.clone());
            self.i += 1;
        }
        c
    }
    fn sym(&mut self, s: char) -> bool {
        self.skip_comments();
        if self.peek() == Some(&Tok::Sym(s)) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    fn args(&mut self) -> Option<Vec<Arg>> {
        let mut out = vec![];
        loop {
            self.skip_comments();
            let Some(tok) = self.peek() else { return Some(out) };
            match tok {
                Tok::Str(s) => {
                    out.push(Arg::Strs(vec![s.clone()]));
                    self.i += 1;
                }
                Tok::Num(n) => {
                    out.push(Arg::Num(*n));
                    self.i += 1;
                }
                Tok::Tag(t) => {
                    out.push(Arg::Tag(t.clone()));
                    self.i += 1;
                }
                Tok::Sym('[') => {
                    self.i += 1;
                    let mut v = vec![];
                    loop {
                        self.skip_comments();
                        match self.peek()? {
                            Tok::Str(s) => {
                                v.push(s.clone());
                                self.i += 1;
                            }
                            Tok::Sym(',') => self.i += 1,
                            Tok::Sym(']') => {
                                self.i += 1;
                                break;
                            }
                            _ => return None,
                        }
                    }
                    out.push(Arg::Strs(v));
                }
                _ => return Some(out),
            }
        }
    }

    fn test(&mut self) -> Option<Test> {
        self.skip_comments();
        let Tok::Ident(name) = self.peek()?.clone() else { return None };
        self.i += 1;
        let args = self.args()?;
        let mut tests = vec![];
        if self.sym('(') {
            loop {
                tests.push(self.test()?);
                if self.sym(',') {
                    continue;
                }
                if self.sym(')') {
                    break;
                }
                return None;
            }
        } else if name == "not" {
            tests.push(self.test()?);
        }
        Some(Test { name, args, tests })
    }

    fn commands(&mut self, top: bool) -> Option<Vec<Cmd>> {
        let mut out = vec![];
        loop {
            let comments = self.skip_comments();
            match self.peek() {
                None if top => return Some(out),
                None => return None,
                Some(Tok::Sym('}')) if !top => return Some(out),
                _ => {}
            }
            let start = self.t[self.i].1;
            let Tok::Ident(name) = self.peek()?.clone() else { return None };
            self.i += 1;
            let mut disabled_test = None;
            let (args, tests) = if matches!(name.as_str(), "if" | "elsif") {
                // `if false # header :contains "subject" "x"` (a disabled Roundcube rule)
                if self.peek() == Some(&Tok::Ident("false".into())) {
                    if let Some((Tok::Comment(c), ..)) = self.t.get(self.i + 1) {
                        disabled_test = Some(c.clone());
                    }
                }
                (vec![], vec![self.test()?])
            } else {
                let args = self.args()?;
                let mut tests = vec![];
                if self.sym('(') {
                    loop {
                        tests.push(self.test()?);
                        if self.sym(',') {
                            continue;
                        }
                        if self.sym(')') {
                            break;
                        }
                        return None;
                    }
                }
                (args, tests)
            };
            let block = if self.sym('{') {
                let b = self.commands(false)?;
                if !self.sym('}') {
                    return None;
                }
                Some(b)
            } else {
                if !self.sym(';') {
                    return None;
                }
                None
            };
            let end = self.t[self.i - 1].2;
            out.push(Cmd { name, args, tests, block, start, end, comments, disabled_test });
        }
    }
}

fn strs(a: &Arg) -> Option<&Vec<String>> {
    if let Arg::Strs(v) = a {
        Some(v)
    } else {
        None
    }
}

/// One Sieve test → a Clear Mail condition.
fn condition(t: &Test) -> Option<Condition> {
    let tags: Vec<&str> = t.args.iter().filter_map(|a| if let Arg::Tag(x) = a { Some(x.as_str()) } else { None }).collect();
    let lists: Vec<&Vec<String>> = t.args.iter().filter_map(strs).collect();
    let mut op = if tags.contains(&"contains") {
        "contains"
    } else if tags.contains(&"matches") {
        "matches"
    } else if tags.iter().any(|x| ["regex", "value", "count", "comparator"].contains(x)) {
        return None;
    } else {
        "is"
    };
    let mut keys = |v: &Vec<String>| -> String {
        // "Invoice*" is Clear Mail's "starts with".
        if op == "matches" && v.iter().all(|k| k.ends_with('*') && !k[..k.len() - 1].contains(['*', '?'])) {
            op = "starts";
            return v.iter().map(|k| k[..k.len() - 1].to_string()).collect::<Vec<_>>().join(", ");
        }
        v.join(", ")
    };
    match t.name.as_str() {
        "address" => {
            let [hdrs, vals] = lists[..] else { return None };
            let hs: Vec<String> = hdrs.iter().map(|h| h.to_ascii_lowercase()).collect();
            let field = match hs.iter().map(String::as_str).collect::<Vec<_>>()[..] {
                ["from"] => "from",
                ["to", "cc"] | ["cc", "to"] | ["to"] => "to",
                ["cc"] => "cc",
                _ => return None,
            };
            if tags.contains(&"localpart") || tags.contains(&"user") || tags.contains(&"detail") {
                return None;
            }
            if tags.contains(&"domain") {
                if op != "is" {
                    return None;
                }
                return Some(Condition { field: field.into(), op: "domain".into(), value: vals.join(", ") });
            }
            let value = keys(vals);
            Some(Condition { field: field.into(), op: op.into(), value })
        }
        "header" => {
            let [hdrs, vals] = lists[..] else { return None };
            let hs: Vec<String> = hdrs.iter().map(|h| h.to_ascii_lowercase()).collect();
            let field = match hs.iter().map(String::as_str).collect::<Vec<_>>()[..] {
                ["subject"] => "subject".to_string(),
                ["from"] => "from".to_string(),
                ["to", "cc"] | ["cc", "to"] | ["to"] => "to".to_string(),
                ["cc"] => "cc".to_string(),
                [_] => format!("header:{}", hdrs[0]),
                _ => return None,
            };
            let value = keys(vals);
            Some(Condition { field, op: op.into(), value })
        }
        "body" => {
            if tags.contains(&"raw") || tags.contains(&"content") {
                return None;
            }
            let [vals] = lists[..] else { return None };
            let value = keys(vals);
            Some(Condition { field: "body".into(), op: op.into(), value })
        }
        "size" => {
            let n = t.args.iter().find_map(|a| if let Arg::Num(n) = a { Some(*n) } else { None })?;
            let op = if tags.contains(&"under") { "under" } else { "over" };
            Some(Condition { field: "size".into(), op: op.into(), value: (n / 1024).to_string() })
        }
        _ => None,
    }
}

/// (match mode, conditions, exceptions) of an `if` test.
fn conditions(t: &Test) -> Option<(String, Vec<Condition>, Vec<Condition>)> {
    let all = |ts: &[Test]| ts.iter().map(condition).collect::<Option<Vec<_>>>();
    match t.name.as_str() {
        "anyof" => Some(("any".into(), all(&t.tests)?, vec![])),
        "allof" => {
            let (neg, pos): (Vec<&Test>, Vec<&Test>) = t.tests.iter().partition(|x| x.name == "not");
            let mut exc = vec![];
            for n in neg {
                let inner = n.tests.first()?;
                if inner.name == "anyof" {
                    exc.extend(all(&inner.tests)?);
                } else {
                    exc.push(condition(inner)?);
                }
            }
            match &pos[..] {
                [one] if one.name == "anyof" || one.name == "allof" => {
                    let (mode, c, e) = conditions(one)?;
                    if !e.is_empty() {
                        return None;
                    }
                    Some((mode, c, exc))
                }
                _ => Some(("all".into(), pos.iter().map(|x| condition(x)).collect::<Option<Vec<_>>>()?, exc)),
            }
        }
        "not" => None,
        _ => Some(("all".into(), vec![condition(t)?], vec![])),
    }
}

fn actions(block: &[Cmd]) -> Option<(Vec<Action>, bool)> {
    let mut out = vec![];
    let mut stop = false;
    for c in block {
        let tags: Vec<&str> = c.args.iter().filter_map(|a| if let Arg::Tag(x) = a { Some(x.as_str()) } else { None }).collect();
        let first = c.args.iter().find_map(strs);
        match c.name.as_str() {
            "fileinto" => {
                let f = first?.first()?.clone();
                out.push(Action { kind: if tags.contains(&"copy") { "copy" } else { "move" }.into(), value: f });
            }
            "addflag" | "setflag" => {
                for f in first? {
                    for one in f.split_whitespace() {
                        out.push(match one.to_ascii_lowercase().as_str() {
                            "\\flagged" => Action { kind: "flag".into(), value: String::new() },
                            "\\seen" => Action { kind: "read".into(), value: String::new() },
                            _ => Action { kind: "keyword".into(), value: one.into() },
                        });
                    }
                }
            }
            // Only "send a copy" maps onto Clear Mail's forward; a plain redirect drops the original.
            "redirect" if tags.contains(&"copy") => out.push(Action { kind: "forward".into(), value: first?.first()?.clone() }),
            "discard" => out.push(Action { kind: "delete".into(), value: String::new() }),
            "stop" => stop = true,
            "keep" => {}
            _ => return None,
        }
    }
    if out.is_empty() {
        return None;
    }
    Some((out, stop))
}

fn rule_name(comments: &[String]) -> Option<String> {
    comments.iter().rev().find_map(|c| {
        let r = c.strip_prefix("rule:")?.trim();
        Some(r.strip_prefix('[').and_then(|x| x.strip_suffix(']')).unwrap_or(r).trim().to_string())
    })
}

/// What a server script holds.
#[derive(Debug, Default)]
pub struct Parsed {
    pub rules: Vec<Rule>,
    pub requires: Vec<String>,
    /// False when the script couldn't be read at all (nothing may be written back over it).
    pub ok: bool,
}

/// Raw Sieve kept as a server rule.
pub fn raw_rule(name: &str, text: &str) -> Rule {
    Rule {
        id: String::new(),
        name: name.into(),
        enabled: true,
        match_mode: "all".into(),
        conditions: vec![],
        actions: vec![Action { kind: "sieve".into(), value: text.trim().to_string() }],
        exceptions: vec![],
        stop: false,
        accounts: vec![],
    }
}

/// Parse a whole script. Clear Mail's own automatic-reply section is skipped (it is rebuilt from the
/// Automatic replies settings).
pub fn parse_script(src: &str) -> Parsed {
    let toks = lex(src);
    let mut p = P { t: &toks, i: 0 };
    let Some(cmds) = p.commands(true) else { return Parsed::default() };
    let mut out = Parsed { ok: true, ..Default::default() };
    let mut in_ooo = false;
    let mut idx = 0;
    while idx < cmds.len() {
        let c = &cmds[idx];
        idx += 1;
        if c.comments.iter().any(|x| x == "clear:ooo-begin" || crate::legacy::alt("clear:ooo-begin").as_deref() == Some(x.as_str())) {
            in_ooo = true;
        }
        let ends_ooo = |c: &Cmd, src: &str| {
            let rest = src[c.end..].trim_start();
            rest.starts_with("# clear:ooo-end") || crate::legacy::alt("# clear:ooo-end").is_some_and(|o| rest.starts_with(o.as_str()))
        };
        if in_ooo {
            if ends_ooo(c, src) {
                in_ooo = false;
            }
            continue;
        }
        if c.name == "require" {
            out.requires.extend(c.args.iter().filter_map(strs).flatten().cloned());
            continue;
        }
        let name = rule_name(&c.comments);
        // An if with elsif / else after it stays one server rule.
        let mut end = c.end;
        let mut chained = false;
        while idx < cmds.len() && matches!(cmds[idx].name.as_str(), "elsif" | "else") {
            end = cmds[idx].end;
            idx += 1;
            chained = true;
        }
        let parsed = (c.name == "if" && !chained)
            .then(|| {
                let (acts, stop) = actions(c.block.as_ref()?)?;
                let (enabled, test) = match &c.disabled_test {
                    Some(t) => {
                        let toks = lex(t);
                        (false, P { t: &toks, i: 0 }.test()?)
                    }
                    None => (true, c.tests.first()?.clone()),
                };
                let (mode, conds, exc) = conditions(&test)?;
                Some(Rule {
                    id: String::new(),
                    name: name.clone().unwrap_or_else(|| "Server rule".into()),
                    enabled,
                    match_mode: mode,
                    conditions: conds,
                    actions: acts,
                    exceptions: exc,
                    stop,
                    accounts: vec![],
                })
            })
            .flatten();
        out.rules.push(parsed.unwrap_or_else(|| raw_rule(name.as_deref().unwrap_or("Server rule"), &src[c.start..end])));
    }
    out
}

/// Sieve extensions a raw block needs (so `require` covers it when Clear Mail writes the script back).
pub fn raw_requires(text: &str) -> Vec<&'static str> {
    let mut r = vec![];
    for (tok, _, _) in lex(text) {
        let need: &[&'static str] = match tok {
            Tok::Ident(i) => match i.as_str() {
                "fileinto" => &["fileinto"],
                "addflag" | "setflag" | "removeflag" | "hasflag" => &["imap4flags"],
                "vacation" => &["vacation"],
                "body" => &["body"],
                "currentdate" | "date" => &["date"],
                "reject" => &["reject"],
                "ereject" => &["ereject"],
                "envelope" => &["envelope"],
                "notify" => &["enotify"],
                "set" => &["variables"],
                "include" => &["include"],
                "spamtest" => &["spamtest"],
                "virustest" => &["virustest"],
                "addheader" | "deleteheader" => &["editheader"],
                "duplicate" => &["duplicate"],
                "mailboxexists" => &["mailbox"],
                _ => &[],
            },
            Tok::Tag(t) => match t.as_str() {
                "copy" => &["copy"],
                "value" | "count" => &["relational"],
                "regex" => &["regex"],
                "create" => &["mailbox"],
                "seconds" => &["vacation-seconds"],
                _ => &[],
            },
            _ => &[],
        };
        r.extend_from_slice(need);
    }
    r.sort_unstable();
    r.dedup();
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::compile_script;

    const ROUNDCUBE: &str = r#"require ["fileinto","imap4flags","vacation","copy"];
# rule:[Facturi]
if anyof (header :contains "subject" "factura", address :domain :is "from" ["eon.ro","digi.ro"])
{
	fileinto "INBOX.Facturi";
	stop;
}
# rule:[Newsletter]
if header :contains "list-id" ""
{
	fileinto "INBOX.Newsletters";
	addflag "\\Seen";
}
# rule:[Dezactivat]
if false # header :is "from" "boss@firma.ro"
{
	addflag "\\Flagged";
}
# rule:[Copie contabil]
if allof (address :all :contains "from" "banca", not anyof (header :contains "subject" "promo"))
{
	redirect :copy "contabil@firma.ro";
}
# rule:[Concediu]
if true
{
	vacation :days 1 :subject "Concediu" text:
Sunt in concediu.
.
;
}
# rule:[Redirect]
if size :over 10M
{
	redirect "big@firma.ro";
}
"#;

    #[test]
    fn reads_a_roundcube_script() {
        let p = parse_script(ROUNDCUBE);
        assert!(p.ok);
        assert_eq!(p.rules.len(), 6);
        let f = &p.rules[0];
        assert_eq!((f.name.as_str(), f.match_mode.as_str(), f.stop), ("Facturi", "any", true));
        assert_eq!(f.conditions[1], Condition { field: "from".into(), op: "domain".into(), value: "eon.ro, digi.ro".into() });
        assert_eq!(f.actions, [Action { kind: "move".into(), value: "INBOX.Facturi".into() }]);
        assert_eq!(p.rules[1].conditions[0].field, "header:list-id");
        assert_eq!(p.rules[1].actions[1].kind, "read");
        let d = &p.rules[2];
        assert!(!d.enabled, "if false = disabled");
        assert_eq!(d.conditions[0], Condition { field: "from".into(), op: "is".into(), value: "boss@firma.ro".into() });
        let c = &p.rules[3];
        assert_eq!(c.exceptions, [Condition { field: "subject".into(), op: "contains".into(), value: "promo".into() }]);
        assert_eq!(c.actions[0].kind, "forward");
        // Vacation and a plain redirect stay as server rules, text kept.
        assert_eq!(p.rules[4].actions[0].kind, "sieve");
        assert!(p.rules[4].actions[0].value.contains("Sunt in concediu.\n.\n;"));
        assert_eq!(p.rules[5].name, "Redirect");
        assert_eq!(p.rules[5].actions[0].kind, "sieve");
        assert_eq!(raw_requires(&p.rules[4].actions[0].value), ["vacation"]);
    }

    #[test]
    fn clear_scripts_read_back_identically() {
        let p = parse_script(ROUNDCUBE);
        let script = compile_script(&p.rules, None, "a", "firma.ro", &[], &[]);
        let again = parse_script(&script);
        assert!(again.ok, "{script}");
        assert_eq!(again.rules.len(), p.rules.len(), "{script}");
        for (a, b) in again.rules.iter().zip(&p.rules) {
            assert_eq!(a, b, "\n{script}");
        }
    }

    #[test]
    fn unreadable_script_is_not_ok() {
        assert!(!parse_script("if header :contains \"subject\" {").ok);
        assert!(parse_script("").ok);
    }
}
