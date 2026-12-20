//! Two-way sync of filters with the mail server, so rules made in a webmail show up in Clear Mail and
//! rules made in Clear Mail run on the server.
//!
//! Three-way merge per account: `base` is what the server held after the last sync (stored),
//! `remote` is what it holds now, `local` is Clear Mail's rules.
//! - A rule changed or deleted on the server (and unchanged in Clear Mail) changes or disappears in Clear Mail.
//! - A rule added on the server is added to Clear Mail, for that account.
//! - Anything changed in Clear Mail since the last sync is written to the server (Clear Mail wins a conflict).
//!
//! Sieve servers (ManageSieve): Clear Mail writes into the *active* script, whatever its name (e.g.
//! Roundcube's "roundcube"), in the format webmails read, instead of activating a script of its
//! own, which used to switch the webmail's filters off.
use std::collections::HashSet;

use crate::error::Result;
use crate::rules::Rule;

/// A rule's content, without the fields that aren't stored on the server.
pub fn content(r: &Rule) -> String {
    let mut c = r.clone();
    c.id.clear();
    c.accounts.clear();
    serde_json::to_string(&c).unwrap_or_default()
}

pub struct Merge {
    /// Clear Mail's whole rule list after the merge (all accounts, in order).
    pub rules: Vec<Rule>,
    /// The rule id each server rule got (same order as `remote`).
    pub remote_ids: Vec<String>,
    /// Something changed in Clear Mail's rules.
    pub changed: bool,
    pub added: usize,
    pub updated: usize,
    pub removed: usize,
}

/// Merge the server's current rules for `account` into Clear Mail's rules.
/// `norm` turns a Clear Mail rule into the form it has on the server (written and read back).
/// `others`: the other accounts (a rule for every account that is deleted on this server keeps
/// applying to them).
pub fn merge(base: &[Rule], remote: &[Rule], local: &[Rule], account: &str, others: &[String], norm: &dyn Fn(&Rule) -> Rule) -> Merge {
    let applies = |r: &Rule| r.accounts.is_empty() || r.accounts.iter().any(|a| a == account);
    let mut used: HashSet<String> = HashSet::new();
    let mut remote: Vec<(Rule, bool)> = remote.iter().map(|r| (r.clone(), false)).collect();

    // 1. Recognise server rules: by name against the last sync (same content first), else an
    //    identical Clear Mail rule (first sync), else it is new.
    for (r, added) in remote.iter_mut() {
        // Already known to the caller (e.g. a Gmail filter id mapped to a rule).
        if !r.id.is_empty() && (base.iter().any(|b| b.id == r.id) || local.iter().any(|l| l.id == r.id)) && used.insert(r.id.clone()) {
            continue;
        }
        let rc = content(r);
        let by_base = base
            .iter()
            .filter(|b| b.name == r.name && !used.contains(&b.id))
            .max_by_key(|b| content(b) == rc)
            .map(|b| b.id.clone());
        let id = by_base.or_else(|| local.iter().find(|l| applies(l) && !used.contains(&l.id) && content(&norm(l)) == rc).map(|l| l.id.clone()));
        match id {
            Some(id) => r.id = id,
            None => {
                r.id = uuid::Uuid::new_v4().to_string();
                *added = true;
            }
        }
        used.insert(r.id.clone());
    }

    let remote_ids: Vec<String> = remote.iter().map(|(r, _)| r.id.clone()).collect();
    let mut out = local.to_vec();
    let (mut added, mut updated, mut removed) = (0, 0, 0);
    // 2. Changes and deletions on the server.
    for b in base {
        let Some(pos) = out.iter().position(|l| l.id == b.id) else { continue }; // deleted in Clear Mail: stays deleted
        let unchanged_here = content(&norm(&out[pos])) == content(b);
        if !unchanged_here {
            continue; // changed in Clear Mail: Clear Mail's version goes to the server
        }
        match remote.iter().find(|(r, _)| r.id == b.id) {
            None => {
                removed += 1;
                let l = &mut out[pos];
                if l.accounts.is_empty() && !others.is_empty() {
                    l.accounts = others.to_vec(); // still runs on the other accounts
                } else {
                    l.accounts.retain(|a| a != account);
                    if l.accounts.is_empty() {
                        out.remove(pos);
                    }
                }
            }
            Some((r, _)) if content(r) != content(b) => {
                updated += 1;
                let keep = (out[pos].id.clone(), out[pos].accounts.clone());
                out[pos] = Rule { id: keep.0, accounts: keep.1, ..r.clone() };
            }
            _ => {}
        }
    }
    // 3. New rules from the server, for this account.
    for (r, is_new) in remote {
        if is_new {
            added += 1;
            out.push(Rule { accounts: vec![account.to_string()], ..r });
        }
    }
    Merge { changed: added + updated + removed > 0, rules: out, remote_ids, added, updated, removed }
}

impl crate::store::Store {
    /// Replace the rule list (order kept).
    pub fn replace_rules(&self, rules: &[Rule]) -> Result<()> {
        let ids: Vec<String> = rules.iter().map(|r| r.id.clone()).collect();
        let existing: Vec<String> = self.rules()?.into_iter().map(|r| r.id).collect();
        for id in existing.iter().filter(|i| !ids.contains(i)) {
            self.conn.execute("DELETE FROM rules WHERE id=?1", rusqlite::params![id])?;
        }
        for (i, r) in rules.iter().enumerate() {
            self.save_rule(r)?;
            self.conn.execute("UPDATE rules SET position=?2 WHERE id=?1", rusqlite::params![r.id, i as i64])?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::{Action, Condition};

    fn rule(id: &str, name: &str, subject: &str, folder: &str, accounts: &[&str]) -> Rule {
        Rule {
            id: id.into(),
            name: name.into(),
            enabled: true,
            match_mode: "all".into(),
            conditions: vec![Condition { field: "subject".into(), op: "contains".into(), value: subject.into() }],
            actions: vec![Action { kind: "move".into(), value: folder.into() }],
            exceptions: vec![],
            stop: false,
            accounts: accounts.iter().map(|s| s.to_string()).collect(),
        }
    }
    fn server(r: &Rule) -> Rule {
        Rule { id: String::new(), accounts: vec![], ..r.clone() }
    }
    fn same(r: &Rule) -> Rule {
        r.clone()
    }

    #[test]
    fn first_sync_imports_webmail_rules_without_duplicates() {
        let mine = rule("r1", "Facturi", "factura", "Facturi", &[]);
        let webmail = rule("", "Clienți", "dosar", "Clienti", &[]);
        let m = merge(&[], &[server(&mine), webmail.clone()], &[mine.clone()], "acc", &[], &same);
        assert_eq!(m.rules.len(), 2, "Clear Mail's own rule is recognised, the webmail one is added");
        assert_eq!(m.added, 1);
        assert_eq!(m.rules[1].name, "Clienți");
        assert_eq!(m.rules[1].accounts, ["acc"]);
    }

    #[test]
    fn server_edits_and_deletions_reach_clear() {
        let a = rule("a", "A", "x", "X", &["acc"]);
        let b = rule("b", "B", "y", "Y", &["acc"]);
        let base = vec![Rule { id: "a".into(), ..server(&a) }, Rule { id: "b".into(), ..server(&b) }];
        // On the server: A now moves to "Z", B is gone.
        let remote = vec![server(&rule("", "A", "x", "Z", &[]))];
        let m = merge(&base, &remote, &[a.clone(), b.clone()], "acc", &[], &same);
        assert_eq!((m.updated, m.removed, m.added), (1, 1, 0));
        assert_eq!(m.rules.len(), 1);
        assert_eq!(m.rules[0].id, "a");
        assert_eq!(m.rules[0].actions[0].value, "Z");
    }

    #[test]
    fn clear_wins_a_conflict_and_global_rules_survive_on_other_accounts() {
        let a = rule("a", "A", "x", "X", &[]);
        let base = vec![Rule { id: "a".into(), ..server(&a) }];
        // Changed in Clear Mail and on the server: Clear Mail's version stays (and is pushed afterwards).
        let local = vec![rule("a", "A", "x", "Clear Mail", &[])];
        let m = merge(&base, &[server(&rule("", "A", "x", "Web", &[]))], &local, "acc", &["other".into()], &same);
        assert_eq!(m.rules[0].actions[0].value, "Clear Mail");
        // Deleted on this server only: the all-accounts rule keeps running on the others.
        let m = merge(&base, &[], &[a.clone()], "acc", &["other".into()], &same);
        assert_eq!(m.rules[0].accounts, ["other"]);
    }
}

impl crate::MailEngine {
    /// A Clear Mail rule as the server will hold it (folders resolved, written as Sieve and read back).
    pub(crate) fn server_form(&self, account_id: &str, r: &Rule) -> Option<Rule> {
        let one = self.resolve_folders_pub(account_id, vec![Rule { accounts: vec![], ..r.clone() }]).ok()?.pop()?;
        let script = crate::rules::compile_script(&[one], None, account_id, "", &[], &[]);
        crate::sieveparse::parse_script(&script).rules.into_iter().next()
    }

    /// Two-way sync of this account's filters with its Sieve server. Returns the script name used.
    pub(crate) async fn sync_sieve(&self, account: &crate::model::Account) -> Result<String> {
        let pass = self.credential(&account.id).await?;
        let base_key = format!("sieve-base:{}", account.id);
        let recovered_key = format!("sieve-recovered:{}", account.id);
        let base: Vec<Rule> = self.db(|s| s.setting(&base_key))?.and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default();
        let recovered = self.db(|s| s.setting(&recovered_key))?.is_some();
        let others: Vec<String> = self.accounts()?.into_iter().map(|a| a.id).filter(|i| *i != account.id).collect();
        let me = self.clone();
        let acc = account.id.clone();
        let mut merged: Option<Merge> = None;
        let target = crate::managesieve::sync_script(&account.imap.host, account.imap.security, &account.username, &pass, |scripts| {
            let active = scripts.iter().find(|s| s.active);
            // Earlier Clear Mail versions activated their own "clear" script, which switched a webmail's
            // filters off. Bring those back once, and write into the webmail's script from now on.
            let ours = |n: &str| n == crate::managesieve::SCRIPT_NAME || crate::legacy::alt(crate::managesieve::SCRIPT_NAME).as_deref() == Some(n);
            let foreign = scripts.iter().filter(|s| !ours(&s.name)).max_by_key(|s| s.name == "roundcube");
            let (target, mut remote_src): (String, Vec<&str>) = match (active, foreign) {
                (Some(a), Some(f)) if ours(&a.name) && !recovered => (f.name.clone(), vec![&a.content, &f.content]),
                (Some(a), _) => (a.name.clone(), vec![&a.content]),
                (None, _) => (crate::managesieve::SCRIPT_NAME.to_string(), vec![]),
            };
            remote_src.retain(|s| !s.trim().is_empty());
            let mut remote = vec![];
            for src in remote_src {
                let p = crate::sieveparse::parse_script(src);
                if !p.ok {
                    return Err(crate::error::MailError::Other(format!("Clear Mail can't read the filters in \"{target}\" on the server, so it left them as they are")));
                }
                remote.extend(p.rules);
            }
            let local = me.rules()?;
            let norm = |r: &Rule| me.server_form(&acc, r).unwrap_or_else(|| r.clone());
            let m = merge(&base, &remote, &local, &acc, &others, &norm);
            if m.changed {
                me.db(|s| s.replace_rules(&m.rules))?;
            }
            merged = Some(m);
            Ok(Some((target, me.sieve_script(&acc)?)))
        })
        .await?
        .unwrap_or_default();
        // What the server holds now, for the next three-way merge.
        let snapshot: Vec<Rule> = self
            .rules()?
            .iter()
            .filter(|r| r.accounts.is_empty() || r.accounts.contains(&account.id))
            .filter_map(|r| self.server_form(&account.id, r).map(|n| Rule { id: r.id.clone(), ..n }))
            .collect();
        self.db(|s| s.set_setting(&base_key, &serde_json::to_string(&snapshot).unwrap_or_default()))?;
        self.db(|s| s.set_setting(&recovered_key, "1"))?;
        if merged.is_some_and(|m| m.changed) {
            (self.notify)("rules", &account.id);
        }
        Ok(target)
    }
}
