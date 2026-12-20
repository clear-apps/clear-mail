//! Local junk filter that learns (REQUIREMENTS M16), on top of the provider's own spam filter.
//! A Bayesian classifier (Robinson–Fisher combining) over sender domain, subject and body words.
//! It learns from "Report junk" and "Not junk", and the first time from the Junk folder (junk) and
//! mail you answered or flagged (good). Mail from your contacts or your own domain is never moved.
//! Everything stays on this computer.
use std::collections::HashSet;

use rusqlite::params;

use crate::error::Result;
use crate::MailEngine;

/// Above this, new mail goes to Junk.
const THRESHOLD: f64 = 0.97;
/// Learn this much of each kind before acting.
const MIN_EACH: i64 = 10;

/// Tokens of a message: sender domain, subject words and body words (unique, at most 500).
pub fn tokens(from: &str, subject: &str, body: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut seen = HashSet::new();
    let mut push = |t: String| {
        if seen.insert(t.clone()) && out.len() < 500 {
            out.push(t);
        }
    };
    if let Some((_, d)) = from.rsplit_once('@') {
        push(format!("from:{}", d.to_lowercase()));
    }
    let words = |s: &str| -> Vec<String> {
        s.split(|c: char| !c.is_alphanumeric() && c != '$' && c != '€' && c != '%')
            .map(|w| w.to_lowercase())
            .filter(|w| (3..=20).contains(&w.chars().count()) && !w.chars().all(|c| c.is_ascii_digit()))
            .collect()
    };
    for w in words(subject) {
        push(format!("s:{w}"));
    }
    for w in words(body) {
        push(w);
    }
    out
}

/// Robinson's token probability with Fisher's chi-square combining → spam probability 0..1.
pub fn score(counts: &[(i64, i64)], spam_msgs: i64, ham_msgs: i64) -> f64 {
    let (s_n, h_n) = (spam_msgs.max(1) as f64, ham_msgs.max(1) as f64);
    let (strength, assumed) = (1.0, 0.5);
    let mut probs: Vec<f64> = counts
        .iter()
        .map(|(s, h)| {
            let (s, h) = (*s as f64, *h as f64);
            let p = (s / s_n) / (s / s_n + h / h_n).max(1e-9);
            let n = s + h;
            (strength * assumed + n * p) / (strength + n)
        })
        .filter(|p| (p - 0.5).abs() > 0.1)
        .collect();
    if probs.is_empty() {
        return 0.5;
    }
    probs.sort_by(|a, b| (b - 0.5).abs().partial_cmp(&(a - 0.5).abs()).unwrap());
    probs.truncate(30);
    let n = probs.len() as f64;
    let chi2q = |x: f64, v: f64| -> f64 {
        // P(chi² with v (even) degrees > x)
        let m = x / 2.0;
        let mut sum = (-m).exp();
        let mut term = sum;
        for i in 1..(v as usize / 2) {
            term *= m / i as f64;
            sum += term;
        }
        sum.min(1.0)
    };
    let h = chi2q(-2.0 * probs.iter().map(|p| p.ln()).sum::<f64>(), 2.0 * n);
    let s = chi2q(-2.0 * probs.iter().map(|p| (1.0 - p).ln()).sum::<f64>(), 2.0 * n);
    (1.0 + h - s) / 2.0
}

impl MailEngine {
    fn junk_db(&self) -> Result<()> {
        self.db(|s| {
            s.conn.execute_batch("CREATE TABLE IF NOT EXISTS junk_tokens (token TEXT PRIMARY KEY, spam INTEGER NOT NULL DEFAULT 0, ham INTEGER NOT NULL DEFAULT 0);")?;
            Ok(())
        })
    }

    fn junk_totals(&self) -> Result<(i64, i64)> {
        let g = |k: &str| -> Result<i64> { Ok(self.db(|s| s.setting(k))?.and_then(|v| v.parse().ok()).unwrap_or(0)) };
        Ok((g("junk:spam")?, g("junk:ham")?))
    }

    pub fn junk_filter_on(&self) -> bool {
        self.db(|s| s.setting("junk:enabled")).ok().flatten().as_deref() != Some("0")
    }

    pub fn set_junk_filter(&self, on: bool) -> Result<()> {
        self.db(|s| s.set_setting("junk:enabled", if on { "1" } else { "0" }))
    }

    fn message_tokens(&self, id: i64) -> Result<Option<Vec<String>>> {
        let Some(m) = self.db(|s| s.summary(id))? else { return Ok(None) };
        let body = self.db(|s| s.message_body_pub(id))?;
        Ok(Some(tokens(&m.from.email, &m.subject, if body.is_empty() { &m.preview } else { &body })))
    }

    /// Learn from messages: `spam` = true for junk. `undo` takes back an earlier opposite lesson.
    pub(crate) fn junk_learn(&self, ids: &[i64], spam: bool) -> Result<()> {
        self.junk_db()?;
        let mut n = 0;
        for &id in ids {
            let Some(toks) = self.message_tokens(id)? else { continue };
            self.db(|s| {
                let tx = s.conn.unchecked_transaction()?;
                for t in &toks {
                    let sql = if spam {
                        "INSERT INTO junk_tokens (token, spam) VALUES (?1, 1) ON CONFLICT(token) DO UPDATE SET spam = spam + 1"
                    } else {
                        "INSERT INTO junk_tokens (token, ham) VALUES (?1, 1) ON CONFLICT(token) DO UPDATE SET ham = ham + 1"
                    };
                    tx.execute(sql, params![t])?;
                }
                tx.commit()?;
                Ok(())
            })?;
            n += 1;
        }
        let (s, h) = self.junk_totals()?;
        let key = if spam { "junk:spam" } else { "junk:ham" };
        let v = if spam { s + n } else { h + n };
        self.db(|st| st.set_setting(key, &v.to_string()))
    }

    /// The probability that a message is junk (0.5 = no idea yet).
    pub fn junk_score(&self, id: i64) -> Result<f64> {
        self.junk_db()?;
        let (s_n, h_n) = self.junk_totals()?;
        let Some(toks) = self.message_tokens(id)? else { return Ok(0.5) };
        let counts: Vec<(i64, i64)> = self.db(|s| {
            let mut st = s.conn.prepare("SELECT spam, ham FROM junk_tokens WHERE token=?1")?;
            let mut out = vec![];
            for t in &toks {
                if let Ok(c) = st.query_row(params![t], |r| Ok((r.get(0)?, r.get(1)?))) {
                    out.push(c);
                }
            }
            Ok(out)
        })?;
        Ok(score(&counts, s_n, h_n))
    }

    /// First run: learn from the Junk folder and from mail you answered or flagged.
    fn junk_bootstrap(&self) -> Result<()> {
        if self.db(|s| s.setting("junk:bootstrapped"))?.is_some() {
            return Ok(());
        }
        let pick = |sql: &str| -> Result<Vec<i64>> {
            self.db(|s| {
                let mut st = s.conn.prepare(sql)?;
                let rows = st.query_map([], |r| r.get(0))?;
                Ok(rows.filter_map(|r| r.ok()).collect())
            })
        };
        let spam = pick("SELECT m.id FROM messages m JOIN folders f ON f.id=m.folder_id WHERE f.role='junk' ORDER BY m.date DESC LIMIT 300")?;
        let ham = pick("SELECT m.id FROM messages m JOIN folders f ON f.id=m.folder_id WHERE f.role IN ('inbox','archive') AND (m.answered=1 OR m.flagged=1) ORDER BY m.date DESC LIMIT 300")?;
        self.junk_learn(&spam, true)?;
        self.junk_learn(&ham, false)?;
        self.db(|s| s.set_setting("junk:bootstrapped", "1"))
    }

    /// New Inbox mail: move what looks like junk to Junk. Returns the ids that stay.
    pub(crate) async fn junk_check_new(&self, account_id: &str, ids: &[i64]) -> Vec<i64> {
        if !self.junk_filter_on() || self.junk_bootstrap().is_err() {
            return ids.to_vec();
        }
        let Ok((s_n, h_n)) = self.junk_totals() else { return ids.to_vec() };
        if s_n < MIN_EACH || h_n < MIN_EACH {
            return ids.to_vec();
        }
        let me: Vec<String> = self.accounts().unwrap_or_default().into_iter().map(|a| a.email.to_lowercase()).collect();
        let domains: HashSet<String> = me.iter().filter_map(|e| e.rsplit_once('@').map(|x| x.1.to_string())).collect();
        let contacts: HashSet<String> = self.contacts_list(None, "", false).map(|cs| cs.into_iter().flat_map(|c| c.card.emails.into_iter().map(|e| e.value.to_lowercase())).collect()).unwrap_or_default();
        let mut junk = vec![];
        let mut keep = vec![];
        for &id in ids {
            let Ok(Some(m)) = self.db(|s| s.summary(id)) else { continue };
            let from = m.from.email.to_lowercase();
            let trusted = contacts.contains(&from) || from.rsplit_once('@').is_some_and(|(_, d)| domains.contains(d)) || me.contains(&from);
            if !trusted && self.junk_score(id).unwrap_or(0.5) > THRESHOLD {
                junk.push(id);
            } else {
                keep.push(id);
            }
        }
        if !junk.is_empty() && self.move_messages(&junk, Some("junk"), None).await.is_ok() {
            (self.notify)("junk-moved", account_id);
        } else {
            keep.extend(junk);
        }
        keep
    }

    /// How much the filter knows: (junk messages, good messages).
    pub fn junk_stats(&self) -> Result<(i64, i64)> {
        self.junk_totals()
    }
}

/// Spam probabilities in a tiny corpus behave as expected.
#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn learns_and_scores() {
        let spam: Vec<Vec<String>> = (0..20).map(|i| tokens("promo@deals.biz", &format!("Câștigă premiu {i}"), "Oferta exclusiva bonus casino gratis click acum")).collect();
        let ham: Vec<Vec<String>> = (0..20).map(|i| tokens("ioana@firma.ro", &format!("Buget Q{i}"), "Atașez cifrele pentru ședința de joi, mulțumesc")).collect();
        let mut table: HashMap<String, (i64, i64)> = HashMap::new();
        for t in spam.iter().flatten() {
            table.entry(t.clone()).or_default().0 += 1;
        }
        for t in ham.iter().flatten() {
            table.entry(t.clone()).or_default().1 += 1;
        }
        let s = |toks: Vec<String>| score(&toks.iter().filter_map(|t| table.get(t).copied()).collect::<Vec<_>>(), 20, 20);
        assert!(s(tokens("win@deals.biz", "Premiu bonus", "casino gratis, click acum")) > 0.97);
        assert!(s(tokens("radu@firma.ro", "Ședința de joi", "cifrele pentru buget")) < 0.1);
        assert!((s(tokens("x@y.z", "hello", "unknown words only")) - 0.5).abs() < 0.01);
    }
}
