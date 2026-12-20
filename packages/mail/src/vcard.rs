//! vCard 3.0/4.0 (RFC 6350) parsing and writing, plus CSV import/export (Outlook/Gmail column names).
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Typed {
    /// work | home | mobile | other …
    pub kind: String,
    pub value: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ContactCard {
    pub uid: String,
    pub display_name: String,
    pub first_name: String,
    pub last_name: String,
    pub emails: Vec<Typed>,
    pub phones: Vec<Typed>,
    pub company: String,
    pub department: String,
    pub title: String,
    pub address: String,
    pub birthday: String,
    pub notes: String,
    pub website: String,
    /// Group names (vCard CATEGORIES).
    pub groups: Vec<String>,
    /// KIND:group distribution lists keep their member emails here.
    pub members: Vec<String>,
    pub is_group: bool,
}

impl ContactCard {
    pub fn name(&self) -> String {
        if !self.display_name.trim().is_empty() {
            return self.display_name.trim().into();
        }
        let n = format!("{} {}", self.first_name.trim(), self.last_name.trim()).trim().to_string();
        if !n.is_empty() {
            return n;
        }
        self.emails.first().map(|e| e.value.clone()).or_else(|| (!self.company.is_empty()).then(|| self.company.clone())).unwrap_or_default()
    }
}

fn unfold(src: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for l in src.split('\n') {
        let l = l.strip_suffix('\r').unwrap_or(l);
        if (l.starts_with(' ') || l.starts_with('\t')) && !out.is_empty() {
            out.last_mut().unwrap().push_str(&l[1..]);
        } else if !l.is_empty() {
            out.push(l.to_string());
        }
    }
    out
}

fn unescape(s: &str) -> String {
    let mut o = String::new();
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('n') | Some('N') => o.push('\n'),
                Some(x) => o.push(x),
                None => {}
            }
        } else {
            o.push(c);
        }
    }
    o
}

fn escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace(',', "\\,").replace(';', "\\;").replace('\n', "\\n")
}

fn split_unescaped(s: &str, sep: char) -> Vec<String> {
    let mut parts = vec![String::new()];
    let mut esc = false;
    for c in s.chars() {
        if esc {
            parts.last_mut().unwrap().push('\\');
            parts.last_mut().unwrap().push(c);
            esc = false;
        } else if c == '\\' {
            esc = true;
        } else if c == sep {
            parts.push(String::new());
        } else {
            parts.last_mut().unwrap().push(c);
        }
    }
    parts.into_iter().map(|p| unescape(&p)).collect()
}

fn kind_of(params: &str) -> String {
    let p = params.to_ascii_lowercase();
    for k in ["cell", "mobile", "work", "home", "fax", "main"] {
        if p.contains(k) {
            return if k == "cell" { "mobile".into() } else { k.into() };
        }
    }
    "other".into()
}

/// Parse every VCARD in the text.
pub fn parse(src: &str) -> Vec<ContactCard> {
    let mut out = vec![];
    let mut cur: Option<ContactCard> = None;
    for line in unfold(src) {
        let Some((head, value)) = line.split_once(':') else { continue };
        let mut hp = head.splitn(2, ';');
        let name = hp.next().unwrap_or("").to_ascii_uppercase();
        let name = name.rsplit('.').next().unwrap_or(&name).to_string(); // "item1.EMAIL"
        let params = hp.next().unwrap_or("");
        match name.as_str() {
            "BEGIN" if value.eq_ignore_ascii_case("VCARD") => cur = Some(ContactCard::default()),
            "END" if value.eq_ignore_ascii_case("VCARD") => {
                if let Some(c) = cur.take() {
                    out.push(c);
                }
            }
            _ => {
                let Some(c) = cur.as_mut() else { continue };
                match name.as_str() {
                    "UID" => c.uid = value.trim().to_string(),
                    "FN" => c.display_name = unescape(value),
                    "N" => {
                        let p = split_unescaped(value, ';');
                        c.last_name = p.first().cloned().unwrap_or_default();
                        c.first_name = p.get(1).cloned().unwrap_or_default();
                    }
                    "EMAIL" => c.emails.push(Typed { kind: kind_of(params), value: value.trim().to_string() }),
                    "TEL" => c.phones.push(Typed { kind: kind_of(params), value: value.trim().trim_start_matches("tel:").to_string() }),
                    "ORG" => {
                        let p = split_unescaped(value, ';');
                        c.company = p.first().cloned().unwrap_or_default();
                        c.department = p.get(1).cloned().unwrap_or_default();
                    }
                    "TITLE" => c.title = unescape(value),
                    "ADR" => c.address = split_unescaped(value, ';').into_iter().filter(|s| !s.trim().is_empty()).collect::<Vec<_>>().join(", "),
                    "BDAY" => c.birthday = value.trim().to_string(),
                    "NOTE" => c.notes = unescape(value),
                    "URL" => c.website = value.trim().to_string(),
                    "CATEGORIES" => c.groups = split_unescaped(value, ',').into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect(),
                    "KIND" | "X-ADDRESSBOOKSERVER-KIND" if value.eq_ignore_ascii_case("group") => c.is_group = true,
                    "MEMBER" | "X-ADDRESSBOOKSERVER-MEMBER" => c.members.push(value.trim().trim_start_matches("mailto:").to_string()),
                    _ => {}
                }
            }
        }
    }
    out
}

fn fold(line: &str) -> String {
    let mut out = String::new();
    let mut n = 0;
    for ch in line.chars() {
        if n + ch.len_utf8() > 75 {
            out.push_str("\r\n ");
            n = 1;
        }
        out.push(ch);
        n += ch.len_utf8();
    }
    out + "\r\n"
}

pub fn write(c: &ContactCard) -> String {
    let mut l = vec!["BEGIN:VCARD".to_string(), "VERSION:3.0".into(), "PRODID:-//Clear//Clear Mail Mail//EN".into()];
    l.push(format!("UID:{}", c.uid));
    l.push(format!("FN:{}", escape(&c.name())));
    l.push(format!("N:{};{};;;", escape(&c.last_name), escape(&c.first_name)));
    if c.is_group {
        l.push("X-ADDRESSBOOKSERVER-KIND:group".into());
        for m in &c.members {
            l.push(format!("X-ADDRESSBOOKSERVER-MEMBER:mailto:{m}"));
        }
    }
    for e in &c.emails {
        l.push(format!("EMAIL;TYPE=INTERNET,{}:{}", e.kind.to_ascii_uppercase(), e.value));
    }
    for p in &c.phones {
        let t = if p.kind == "mobile" { "CELL" } else { &p.kind };
        l.push(format!("TEL;TYPE={}:{}", t.to_ascii_uppercase(), p.value));
    }
    if !c.company.is_empty() || !c.department.is_empty() {
        l.push(format!("ORG:{};{}", escape(&c.company), escape(&c.department)));
    }
    if !c.title.is_empty() {
        l.push(format!("TITLE:{}", escape(&c.title)));
    }
    if !c.address.is_empty() {
        l.push(format!("ADR;TYPE=WORK:;;{};;;;", escape(&c.address)));
    }
    if !c.birthday.is_empty() {
        l.push(format!("BDAY:{}", c.birthday));
    }
    if !c.website.is_empty() {
        l.push(format!("URL:{}", c.website));
    }
    if !c.notes.is_empty() {
        l.push(format!("NOTE:{}", escape(&c.notes)));
    }
    if !c.groups.is_empty() {
        l.push(format!("CATEGORIES:{}", c.groups.iter().map(|g| escape(g)).collect::<Vec<_>>().join(",")));
    }
    l.push("END:VCARD".into());
    l.into_iter().map(|x| fold(&x)).collect()
}

// ── CSV (Outlook "Export to CSV", Gmail export) ────────────────────────────

fn csv_rows(src: &str) -> Vec<Vec<String>> {
    let mut rows = vec![];
    let mut row = vec![];
    let mut field = String::new();
    let mut q = false;
    let mut chars = src.trim_start_matches('\u{feff}').chars().peekable();
    // Excel in Romanian locales writes ';' separated files.
    let first_line: String = src.lines().next().unwrap_or("").to_string();
    let sep = if first_line.matches(';').count() > first_line.matches(',').count() { ';' } else { ',' };
    while let Some(c) = chars.next() {
        match (c, q) {
            ('"', true) if chars.peek() == Some(&'"') => {
                field.push('"');
                chars.next();
            }
            ('"', _) => q = !q,
            (c, false) if c == sep => row.push(std::mem::take(&mut field)),
            ('\n', false) => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
            }
            ('\r', false) => {}
            (c, _) => field.push(c),
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

pub fn parse_csv(src: &str) -> Vec<ContactCard> {
    let rows = csv_rows(src);
    let Some(head) = rows.first() else { return vec![] };
    let col = |names: &[&str]| head.iter().position(|h| names.iter().any(|n| h.trim().eq_ignore_ascii_case(n)));
    let first = col(&["First Name", "Given Name", "Prenume"]);
    let last = col(&["Last Name", "Family Name", "Nume"]);
    let full = col(&["Name", "Display Name", "Full Name"]);
    let emails: Vec<usize> = head
        .iter()
        .enumerate()
        .filter(|(_, h)| {
            let h = h.to_ascii_lowercase();
            (h.contains("e-mail") || h.contains("email")) && !h.contains("type") && !h.contains("display")
        })
        .map(|(i, _)| i)
        .collect();
    let phones: Vec<(usize, String)> = head
        .iter()
        .enumerate()
        .filter(|(_, h)| {
            let h = h.to_ascii_lowercase();
            (h.contains("phone") || h.contains("telefon")) && !h.contains("type")
        })
        .map(|(i, h)| (i, kind_of(h)))
        .collect();
    let company = col(&["Company", "Organization 1 - Name", "Organization Name", "Companie"]);
    let title = col(&["Job Title", "Organization 1 - Title", "Title"]);
    let dept = col(&["Department", "Organization 1 - Department"]);
    let notes = col(&["Notes", "Note"]);
    let get = |r: &Vec<String>, i: Option<usize>| i.and_then(|i| r.get(i)).map(|s| s.trim().to_string()).unwrap_or_default();
    rows.iter()
        .skip(1)
        .filter_map(|r| {
            let mut c = ContactCard {
                first_name: get(r, first),
                last_name: get(r, last),
                display_name: get(r, full),
                company: get(r, company),
                title: get(r, title),
                department: get(r, dept),
                notes: get(r, notes),
                ..Default::default()
            };
            for &i in &emails {
                if let Some(v) = r.get(i).map(|s| s.trim()).filter(|s| s.contains('@')) {
                    c.emails.push(Typed { kind: if c.emails.is_empty() { "work".into() } else { "other".into() }, value: v.to_string() });
                }
            }
            for (i, k) in &phones {
                if let Some(v) = r.get(*i).map(|s| s.trim()).filter(|s| !s.is_empty()) {
                    c.phones.push(Typed { kind: k.clone(), value: v.to_string() });
                }
            }
            (!c.name().is_empty()).then_some(c)
        })
        .collect()
}

pub fn write_csv(cards: &[ContactCard]) -> String {
    let q = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
    let mut out = String::from("First Name,Last Name,Display Name,E-mail Address,E-mail 2 Address,Mobile Phone,Business Phone,Company,Department,Job Title,Notes\r\n");
    for c in cards.iter().filter(|c| !c.is_group) {
        let phone = |k: &str| c.phones.iter().find(|p| p.kind == k).map(|p| p.value.clone()).unwrap_or_default();
        let row = [
            c.first_name.clone(),
            c.last_name.clone(),
            c.name(),
            c.emails.first().map(|e| e.value.clone()).unwrap_or_default(),
            c.emails.get(1).map(|e| e.value.clone()).unwrap_or_default(),
            phone("mobile"),
            phone("work"),
            c.company.clone(),
            c.department.clone(),
            c.title.clone(),
            c.notes.clone(),
        ];
        out.push_str(&row.iter().map(|s| q(s)).collect::<Vec<_>>().join(","));
        out.push_str("\r\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vcard_round_trip() {
        let src = "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:c1\r\nFN:Ioana Marin\r\nN:Marin;Ioana;;;\r\nitem1.EMAIL;type=INTERNET;type=WORK:ioana.marin@firma.ro\r\n\
TEL;TYPE=CELL:+40 721 000 000\r\nORG:Clear Mail;Finance\r\nTITLE:Finance Lead\r\nNOTE:Cluj office\\, 3rd floor\r\nCATEGORIES:Finance,Favorites\r\nEND:VCARD\r\n";
        let c = &parse(src)[0];
        assert_eq!((c.first_name.as_str(), c.last_name.as_str(), c.company.as_str(), c.department.as_str()), ("Ioana", "Marin", "Clear Mail", "Finance"));
        assert_eq!(c.emails[0], Typed { kind: "work".into(), value: "ioana.marin@firma.ro".into() });
        assert_eq!(c.phones[0].kind, "mobile");
        assert_eq!(c.notes, "Cluj office, 3rd floor");
        assert_eq!(c.groups, vec!["Finance", "Favorites"]);
        let back = &parse(&write(c))[0];
        assert_eq!(back, c);
    }

    #[test]
    fn csv_outlook_and_semicolons() {
        let outlook = "First Name,Last Name,E-mail Address,Mobile Phone,Company\r\nRadu,Popa,radu.popa@firma.ro,0722 111 222,Clear Mail\r\n\"Dan, Jr\",Vasile,dan@firma.ro,,\r\n";
        let cs = parse_csv(outlook);
        assert_eq!(cs.len(), 2);
        assert_eq!(cs[0].name(), "Radu Popa");
        assert_eq!(cs[0].phones[0].kind, "mobile");
        assert_eq!(cs[1].first_name, "Dan, Jr");
        let ro = "Prenume;Nume;E-mail Address\nElena;Dobre;elena@firma.ro\n";
        assert_eq!(parse_csv(ro)[0].emails[0].value, "elena@firma.ro");
        let again = parse_csv(&write_csv(&cs));
        assert_eq!(again[1].first_name, "Dan, Jr");
    }
}
