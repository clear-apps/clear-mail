//! Clear Mail Tasks (design 5f): lists, smart lists (My day, Important, Planned, Flagged email),
//! steps, due dates, reminders, tasks created from emails. Exports as iCalendar VTODO.
use chrono::{Datelike, Duration as ChronoDuration, NaiveDate, TimeZone, Weekday};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::error::{MailError, Result};
use crate::store::{now, Store};
use crate::MailEngine;

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Step {
    pub title: String,
    pub done: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Task {
    pub id: i64,
    pub list_id: i64,
    pub uid: String,
    pub title: String,
    pub notes: String,
    /// Due date: midnight UTC of the day.
    pub due: Option<i64>,
    pub reminder: Option<i64>,
    pub important: bool,
    pub completed: Option<i64>,
    /// yyyy-mm-dd when added to "My day".
    pub my_day: Option<String>,
    pub steps: Vec<Step>,
    pub source_message: Option<i64>,
    pub source_subject: String,
    pub source_from: String,
    pub created: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskList {
    pub id: i64,
    pub name: String,
    pub color: String,
    pub shared_with: String,
    pub open: i64,
    /// "local" | "caldav" (VTODO collection) | "graph" (Microsoft To Do)
    pub kind: String,
    pub account_id: Option<String>,
    pub read_only: bool,
}

impl TaskList {
    pub fn synced(&self) -> bool {
        self.kind == "caldav" || self.kind == "graph"
    }
}

/// A task waiting to go to the server: the task, its server href / etag and the server's text.
pub struct DirtyTask {
    pub task: Task,
    pub href: Option<String>,
    pub etag: Option<String>,
    pub raw: String,
}

fn today() -> String {
    crate::ical::system_tz().from_utc_datetime(&chrono::Utc::now().naive_utc()).format("%Y-%m-%d").to_string()
}

const COLS: &str = "id,list_id,uid,title,notes,due,reminder,important,completed,my_day,steps,source_message,source_subject,source_from,created";

fn row(r: &rusqlite::Row) -> rusqlite::Result<Task> {
    let steps: String = r.get(10)?;
    Ok(Task {
        id: r.get(0)?,
        list_id: r.get(1)?,
        uid: r.get(2)?,
        title: r.get(3)?,
        notes: r.get(4)?,
        due: r.get(5)?,
        reminder: r.get(6)?,
        important: r.get(7)?,
        completed: r.get(8)?,
        my_day: r.get(9)?,
        steps: serde_json::from_str(&steps).unwrap_or_default(),
        source_message: r.get(11)?,
        source_subject: r.get(12)?,
        source_from: r.get(13)?,
        created: r.get(14)?,
    })
}

impl Store {
    pub fn task_lists(&self) -> Result<Vec<TaskList>> {
        let mut st = self.conn.prepare(
            "SELECT l.id,l.name,l.color,l.shared_with,(SELECT COUNT(*) FROM tasks t WHERE t.list_id=l.id AND t.completed IS NULL),l.kind,l.account_id,l.read_only
             FROM task_lists l ORDER BY l.kind <> 'local', l.position, l.id",
        )?;
        let rows = st.query_map([], |r| {
            Ok(TaskList { id: r.get(0)?, name: r.get(1)?, color: r.get(2)?, shared_with: r.get(3)?, open: r.get(4)?, kind: r.get(5)?, account_id: r.get(6)?, read_only: r.get(7)? })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn task_list(&self, id: i64) -> Result<Option<TaskList>> {
        Ok(self.task_lists()?.into_iter().find(|l| l.id == id))
    }

    /// The list's server address (CalDAV collection URL or To Do list id).
    pub fn task_list_url(&self, id: i64) -> Result<String> {
        Ok(self.conn.query_row("SELECT url FROM task_lists WHERE id=?1", params![id], |r| r.get(0)).optional()?.unwrap_or_default())
    }

    /// Insert or refresh a list found on a server (keeps a rename not yet sent, colour and order).
    pub fn upsert_task_list(&self, account_id: &str, url: &str, name: &str, kind: &str, read_only: bool) -> Result<i64> {
        let existing: Option<i64> = self.conn.query_row("SELECT id FROM task_lists WHERE account_id=?1 AND url=?2", params![account_id, url], |r| r.get(0)).optional()?;
        match existing {
            Some(id) => {
                self.conn.execute("UPDATE task_lists SET name=CASE WHEN renamed=1 THEN name ELSE ?2 END, read_only=?3 WHERE id=?1", params![id, name, read_only])?;
                Ok(id)
            }
            None => {
                self.conn.execute(
                    "INSERT INTO task_lists (name,account_id,url,kind,read_only,position) VALUES (?1,?2,?3,?4,?5,(SELECT COALESCE(MAX(position)+1,0) FROM task_lists))",
                    params![name, account_id, url, kind, read_only],
                )?;
                Ok(self.conn.last_insert_rowid())
            }
        }
    }

    pub fn dirty_tasks(&self, list_id: i64) -> Result<Vec<DirtyTask>> {
        let mut st = self.conn.prepare(&format!("SELECT {COLS},href,etag,raw FROM tasks WHERE list_id=?1 AND dirty=1"))?;
        let rows = st.query_map(params![list_id], |r| Ok(DirtyTask { task: row(r)?, href: r.get(15)?, etag: r.get(16)?, raw: r.get(17)? }))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// href → (task id, etag, dirty) for the list's tasks that are on the server.
    pub fn task_hrefs(&self, list_id: i64) -> Result<std::collections::HashMap<String, (i64, Option<String>, bool)>> {
        let mut st = self.conn.prepare("SELECT href,id,etag,dirty FROM tasks WHERE list_id=?1 AND href IS NOT NULL")?;
        let rows = st.query_map(params![list_id], |r| Ok((r.get::<_, String>(0)?, (r.get(1)?, r.get(2)?, r.get(3)?))))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn set_task_synced(&self, id: i64, href: &str, etag: Option<&str>, raw: &str) -> Result<()> {
        self.conn.execute("UPDATE tasks SET href=?2, etag=?3, raw=?4, dirty=0 WHERE id=?1", params![id, href, etag, raw])?;
        Ok(())
    }

    /// A task as the server holds it. Keeps what only this computer knows (My day, the email it
    /// came from, the order).
    pub fn put_remote_task(&self, list_id: i64, t: &Task, href: &str, etag: Option<&str>, raw: &str) -> Result<i64> {
        let steps = serde_json::to_string(&t.steps).unwrap_or_default();
        let existing: Option<i64> = self
            .conn
            .query_row("SELECT id FROM tasks WHERE list_id=?1 AND (href=?2 OR (href IS NULL AND uid=?3 AND uid<>''))", params![list_id, href, t.uid], |r| r.get(0))
            .optional()?;
        match existing {
            Some(id) => {
                self.conn.execute(
                    "UPDATE tasks SET uid=?2,title=?3,notes=?4,due=?5,reminder=?6,important=?7,completed=?8,steps=?9,href=?10,etag=?11,raw=?12,dirty=0 WHERE id=?1",
                    params![id, t.uid, t.title, t.notes, t.due, t.reminder, t.important, t.completed, steps, href, etag, raw],
                )?;
                Ok(id)
            }
            None => {
                self.conn.execute(
                    "INSERT INTO tasks (list_id,uid,title,notes,due,reminder,important,completed,steps,href,etag,raw,dirty,created,position)
                     VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,0,?13,(SELECT COALESCE(MAX(position)+1,0) FROM tasks))",
                    params![list_id, t.uid, t.title, t.notes, t.due, t.reminder, t.important, t.completed, steps, href, etag, raw, if t.created > 0 { t.created } else { now() }],
                )?;
                Ok(self.conn.last_insert_rowid())
            }
        }
    }

    pub fn tombstones(&self, list_id: i64) -> Result<Vec<(String, Option<String>)>> {
        let mut st = self.conn.prepare("SELECT href, etag FROM task_tombstones WHERE list_id=?1")?;
        let rows = st.query_map(params![list_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn drop_tombstone(&self, list_id: i64, href: &str) -> Result<()> {
        self.conn.execute("DELETE FROM task_tombstones WHERE list_id=?1 AND href=?2", params![list_id, href])?;
        Ok(())
    }

    /// Delete a task; a task on a server leaves a tombstone so the next sync deletes it there.
    pub fn remove_task(&self, id: i64) -> Result<Option<i64>> {
        let row: Option<(i64, Option<String>, Option<String>)> =
            self.conn.query_row("SELECT list_id, href, etag FROM tasks WHERE id=?1", params![id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?;
        let Some((list, href, etag)) = row else { return Ok(None) };
        if let Some(h) = href {
            self.conn.execute("INSERT OR REPLACE INTO task_tombstones (list_id, href, etag) VALUES (?1,?2,?3)", params![list, h, etag])?;
        }
        self.conn.execute("DELETE FROM tasks WHERE id=?1", params![id])?;
        Ok(Some(list))
    }

    /// `view`: "list:<id>" | "myday" | "important" | "planned" | "all" | "completed".
    pub fn tasks(&self, view: &str) -> Result<Vec<Task>> {
        let (cond, arg): (&str, String) = match view {
            "myday" => ("my_day = ?1 AND (completed IS NULL OR completed > strftime('%s','now') - 86400)", today()),
            "important" => ("important = 1 AND completed IS NULL AND ?1 = ?1", String::new()),
            "planned" => ("due IS NOT NULL AND completed IS NULL AND ?1 = ?1", String::new()),
            "completed" => ("completed IS NOT NULL AND ?1 = ?1", String::new()),
            "all" => ("completed IS NULL AND ?1 = ?1", String::new()),
            v => ("list_id = ?1", v.strip_prefix("list:").unwrap_or("0").to_string()),
        };
        let order = if view == "planned" { "due, position" } else { "completed IS NOT NULL, position, created DESC" };
        let mut st = self.conn.prepare(&format!("SELECT {COLS} FROM tasks WHERE {cond} ORDER BY {order}"))?;
        let rows = st.query_map(params![arg], row)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn task(&self, id: i64) -> Result<Option<Task>> {
        Ok(self.conn.query_row(&format!("SELECT {COLS} FROM tasks WHERE id=?1"), params![id], row).optional()?)
    }

    pub fn save_task(&self, t: &Task) -> Result<i64> {
        let steps = serde_json::to_string(&t.steps).unwrap_or_default();
        if t.id > 0 {
            // Moved to another list: the copy on the old list's server goes (tombstone).
            let old: Option<(i64, Option<String>, Option<String>)> =
                self.conn.query_row("SELECT list_id, href, etag FROM tasks WHERE id=?1", params![t.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?;
            if let Some((old_list, Some(href), etag)) = old {
                if old_list != t.list_id {
                    self.conn.execute("INSERT OR REPLACE INTO task_tombstones (list_id, href, etag) VALUES (?1,?2,?3)", params![old_list, href, etag])?;
                    self.conn.execute("UPDATE tasks SET href=NULL, etag=NULL, raw='' WHERE id=?1", params![t.id])?;
                }
            }
            self.conn.execute(
                "UPDATE tasks SET list_id=?2,title=?3,notes=?4,due=?5,reminder=?6,important=?7,completed=?8,my_day=?9,steps=?10,dirty=1 WHERE id=?1",
                params![t.id, t.list_id, t.title, t.notes, t.due, t.reminder, t.important, t.completed, t.my_day, steps],
            )?;
            return Ok(t.id);
        }
        self.conn.execute(
            "INSERT INTO tasks (list_id,uid,title,notes,due,reminder,important,completed,my_day,steps,source_message,source_subject,source_from,dirty,position)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,1,(SELECT COALESCE(MIN(position)-1,0) FROM tasks))",
            params![t.list_id, t.uid, t.title, t.notes, t.due, t.reminder, t.important, t.completed, t.my_day, steps, t.source_message, t.source_subject, t.source_from],
        )?;
        Ok(self.conn.last_insert_rowid())
    }
}

/// Quick add (design 5f "Add a task — try 'Send board pack Friday'"): pulls a due date out of the text.
/// Understands today/tomorrow, weekday names (EN + RO), "next week", dd.mm(.yyyy) and dd/mm.
pub fn parse_quick(text: &str, today: NaiveDate) -> (String, Option<NaiveDate>) {
    let words: Vec<&str> = text.split_whitespace().collect();
    let weekday = |w: &str| -> Option<Weekday> {
        Some(match w.trim_end_matches([',', '.']).to_lowercase().as_str() {
            "monday" | "mon" | "luni" => Weekday::Mon,
            "tuesday" | "tue" | "marti" | "marți" => Weekday::Tue,
            "wednesday" | "wed" | "miercuri" => Weekday::Wed,
            "thursday" | "thu" | "joi" => Weekday::Thu,
            "friday" | "fri" | "vineri" => Weekday::Fri,
            "saturday" | "sat" | "sambata" | "sâmbătă" => Weekday::Sat,
            "sunday" | "sun" | "duminica" | "duminică" => Weekday::Sun,
            _ => return None,
        })
    };
    let mut due = None;
    let mut keep = vec![];
    let mut i = 0;
    while i < words.len() {
        let w = words[i].trim_end_matches([',', '.']).to_lowercase();
        let next = words.get(i + 1).map(|s| s.to_lowercase());
        if due.is_none() {
            if w == "today" || w == "azi" || w == "astazi" || w == "astăzi" {
                due = Some(today);
                i += 1;
                continue;
            }
            if w == "tomorrow" || w == "maine" || w == "mâine" {
                due = Some(today + ChronoDuration::days(1));
                i += 1;
                continue;
            }
            if (w == "next" || w == "saptamana") && next.as_deref().is_some_and(|n| n.starts_with("week") || n.starts_with("viitoare")) {
                let to_mon = (7 - today.weekday().num_days_from_monday()) as i64;
                due = Some(today + ChronoDuration::days(if to_mon == 0 { 7 } else { to_mon }));
                i += 2;
                continue;
            }
            if let Some(wd) = weekday(&w) {
                let diff = (wd.num_days_from_monday() as i64 - today.weekday().num_days_from_monday() as i64).rem_euclid(7);
                due = Some(today + ChronoDuration::days(if diff == 0 { 7 } else { diff }));
                i += 1;
                continue;
            }
            let parts: Vec<&str> = w.split(['.', '/']).collect();
            if (parts.len() == 2 || parts.len() == 3) && parts.iter().all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit())) {
                let d: u32 = parts[0].parse().unwrap_or(0);
                let m: u32 = parts[1].parse().unwrap_or(0);
                let y: i32 = parts.get(2).and_then(|y| y.parse().ok()).map(|y: i32| if y < 100 { 2000 + y } else { y }).unwrap_or(today.year());
                if let Some(mut date) = NaiveDate::from_ymd_opt(y, m, d) {
                    if parts.len() == 2 && date < today {
                        date = NaiveDate::from_ymd_opt(y + 1, m, d).unwrap_or(date);
                    }
                    due = Some(date);
                    i += 1;
                    continue;
                }
            }
        }
        keep.push(words[i]);
        i += 1;
    }
    let mut title = keep.join(" ");
    for tail in [" by", " on", " pe", " până", " pana"] {
        if title.to_lowercase().ends_with(tail) && due.is_some() {
            title.truncate(title.len() - tail.len());
        }
    }
    (title.trim().to_string(), due)
}

impl MailEngine {
    fn ensure_task_list(&self) -> Result<i64> {
        self.db(|s| {
            if let Some(l) = s.task_lists()?.into_iter().next() {
                return Ok(l.id);
            }
            s.conn.execute("INSERT INTO task_lists (name) VALUES ('Tasks')", [])?;
            Ok(s.conn.last_insert_rowid())
        })
    }

    pub fn task_lists(&self) -> Result<Vec<TaskList>> {
        self.ensure_task_list()?;
        self.db(|s| s.task_lists())
    }

    pub fn add_task_list(&self, name: &str) -> Result<i64> {
        self.db(|s| {
            s.conn.execute("INSERT INTO task_lists (name, position) VALUES (?1, (SELECT COALESCE(MAX(position)+1,0) FROM task_lists))", params![name])?;
            Ok(s.conn.last_insert_rowid())
        })
    }

    /// Rename a list; a server list is renamed there at the next sync.
    pub fn rename_task_list(&self, id: i64, name: &str) -> Result<()> {
        let synced = self.db(|s| s.task_list(id))?.is_some_and(|l| l.synced());
        self.db(|s| {
            s.conn.execute("UPDATE task_lists SET name=?2, renamed=?3 WHERE id=?1", params![id, name, synced])?;
            Ok(())
        })?;
        self.sync_task_list_soon(id);
        (self.notify)("tasks", "");
        Ok(())
    }

    pub fn delete_task_list(&self, id: i64) -> Result<()> {
        if self.db(|s| s.task_list(id))?.is_some_and(|l| l.synced()) {
            return Err(MailError::Other("this list is on a server: delete it there (Nextcloud, Outlook / To Do …) or remove the account".into()));
        }
        self.db(|s| {
            s.conn.execute("DELETE FROM task_lists WHERE id=?1", params![id])?;
            Ok(())
        })
    }

    /// Push a server list's changes in the background (when there is a runtime to do it on).
    fn sync_task_list_soon(&self, list_id: i64) {
        if !self.db(|s| s.task_list(list_id)).ok().flatten().is_some_and(|l| l.synced()) {
            return;
        }
        if let Ok(h) = tokio::runtime::Handle::try_current() {
            let me = self.clone();
            h.spawn(async move {
                if let Err(e) = me.sync_task_list(list_id).await {
                    eprintln!("tasks sync: {e}");
                }
            });
        }
    }

    fn check_writable(&self, list_id: i64) -> Result<()> {
        if self.db(|s| s.task_list(list_id))?.is_some_and(|l| l.read_only) {
            return Err(MailError::Other("this list is read-only".into()));
        }
        Ok(())
    }

    // ── server lists ────────────────────────────────────────────────────────

    /// Find the account's task lists: CalDAV collections with VTODO, or Microsoft To Do lists.
    pub async fn discover_task_lists(&self, account_id: &str) -> Result<usize> {
        if self.is_microsoft(account_id) {
            return self.graph_discover_task_lists(account_id).await;
        }
        let acc = self.db(|s| s.account(account_id))?.ok_or_else(|| MailError::Other("account not found".into()))?;
        if acc.dav_url.trim().is_empty() {
            return Ok(0);
        }
        let dav = crate::caldav::Dav::new(&acc.username, &self.credential(account_id).await?)?;
        let found = dav.discover_task_lists(&acc.dav_url).await?;
        for c in &found {
            self.db(|s| s.upsert_task_list(account_id, &c.url, &c.name, "caldav", c.permission == "read"))?;
        }
        (self.notify)("tasks", "");
        Ok(found.len())
    }

    pub async fn sync_task_list(&self, list_id: i64) -> Result<()> {
        let Some(list) = self.db(|s| s.task_list(list_id))? else { return Ok(()) };
        let account = list.account_id.clone().unwrap_or_default();
        let url = self.db(|s| s.task_list_url(list_id))?;
        match list.kind.as_str() {
            "caldav" => self.sync_caldav_tasks(&list, &account, &url).await?,
            "graph" => self.sync_graph_tasks(&list, &account, &url).await?,
            _ => return Ok(()),
        }
        (self.notify)("tasks", "");
        Ok(())
    }

    /// Discover and sync every account's task lists (runs with the calendar sync).
    pub async fn sync_tasks(&self) {
        if let Ok(accounts) = self.all_accounts() {
            for a in accounts {
                if let Err(e) = self.discover_task_lists(&a.id).await {
                    eprintln!("task lists {}: {e}", a.email);
                }
            }
        }
        if let Ok(lists) = self.db(|s| s.task_lists()) {
            for l in lists.iter().filter(|l| l.synced()) {
                if let Err(e) = self.sync_task_list(l.id).await {
                    eprintln!("tasks sync {}: {e}", l.name);
                }
            }
        }
    }

    async fn sync_caldav_tasks(&self, list: &TaskList, account_id: &str, url: &str) -> Result<()> {
        let acc = self.db(|s| s.account(account_id))?.ok_or_else(|| MailError::Other("account not found".into()))?;
        let dav = crate::caldav::Dav::new(&acc.username, &self.credential(account_id).await?)?;
        let tz = crate::ical::system_tz();
        if list.read_only {
            // nothing to push
        } else {
            let renamed: bool = self.db(|s| Ok(s.conn.query_row("SELECT renamed FROM task_lists WHERE id=?1", params![list.id], |r| r.get(0))?))?;
            if renamed {
                dav.set_display_name(url, &list.name).await?;
                self.db(|s| {
                    s.conn.execute("UPDATE task_lists SET renamed=0 WHERE id=?1", params![list.id])?;
                    Ok(())
                })?;
            }
            for (href, etag) in self.db(|s| s.tombstones(list.id))? {
                dav.delete(&href, etag.as_deref()).await?;
                self.db(|s| s.drop_tombstone(list.id, &href))?;
            }
            for d in self.db(|s| s.dirty_tasks(list.id))? {
                let href = d.href.clone().unwrap_or_else(|| {
                    let safe: String = d.task.uid.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '-' }).collect();
                    format!("{}/{safe}.ics", url.trim_end_matches('/'))
                });
                let ics = crate::vtodo::write(&d.task, &d.raw, now());
                match dav.put(&href, &ics, d.etag.as_deref()).await {
                    Ok(etag) => self.db(|s| s.set_task_synced(d.task.id, &href, etag.as_deref(), &ics))?,
                    // Changed on the server meanwhile: the server's version wins (pulled below).
                    Err(e) if e.to_string().contains("conflict") => self.db(|s| {
                        s.conn.execute("UPDATE tasks SET dirty=0, etag='' WHERE id=?1", params![d.task.id])?;
                        Ok(())
                    })?,
                    Err(e) => return Err(e),
                }
            }
        }
        let remote = dav.etags_of(url, "VTODO").await?;
        let local = self.db(|s| s.task_hrefs(list.id))?;
        let changed: Vec<String> = remote
            .iter()
            .filter(|(h, e)| local.get(h).is_none_or(|(_, le, dirty)| !dirty && le.as_deref() != Some(e.as_str())))
            .map(|(h, _)| h.clone())
            .collect();
        for chunk in changed.chunks(50) {
            for (href, etag, data) in dav.multiget(url, chunk).await? {
                if let Some(t) = crate::vtodo::parse(&data, tz).into_iter().next() {
                    self.db(|s| s.put_remote_task(list.id, &t, &href, Some(&etag), &data))?;
                }
            }
        }
        let on_server: std::collections::HashSet<&String> = remote.iter().map(|(h, _)| h).collect();
        for (h, (id, _, dirty)) in &local {
            if !dirty && !on_server.contains(h) {
                self.db(|s| {
                    s.conn.execute("DELETE FROM tasks WHERE id=?1", params![id])?;
                    Ok(())
                })?;
            }
        }
        Ok(())
    }

    pub fn tasks(&self, view: &str) -> Result<Vec<Task>> {
        self.ensure_task_list()?;
        self.db(|s| s.tasks(view))
    }

    /// Quick add from a line of text into a list (or the default list / My day).
    pub fn quick_add_task(&self, view: &str, text: &str) -> Result<i64> {
        let tz = crate::ical::system_tz();
        let today = tz.from_utc_datetime(&chrono::Utc::now().naive_utc()).date_naive();
        let (title, due) = parse_quick(text, today);
        if title.is_empty() {
            return Err(MailError::Other("the task needs a title".into()));
        }
        let list_id = view.strip_prefix("list:").and_then(|v| v.parse().ok()).map(Ok).unwrap_or_else(|| self.ensure_task_list())?;
        let t = Task {
            list_id,
            uid: uuid::Uuid::new_v4().to_string(),
            title,
            due: due.and_then(|d| d.and_hms_opt(0, 0, 0)).map(|d| d.and_utc().timestamp()),
            important: view == "important",
            my_day: (view == "myday").then(today_str),
            ..Default::default()
        };
        self.check_writable(t.list_id)?;
        let id = self.db(|s| s.save_task(&t))?;
        (self.notify)("tasks", "");
        self.sync_task_list_soon(t.list_id);
        Ok(id)
    }

    pub fn save_task(&self, t: &Task) -> Result<i64> {
        let mut t = t.clone();
        if t.uid.is_empty() {
            t.uid = uuid::Uuid::new_v4().to_string();
        }
        if t.list_id == 0 {
            t.list_id = self.ensure_task_list()?;
        }
        self.check_writable(t.list_id)?;
        let old_list = if t.id > 0 { self.db(|s| s.task(t.id))?.map(|o| o.list_id) } else { None };
        let id = self.db(|s| s.save_task(&t))?;
        (self.notify)("tasks", "");
        self.sync_task_list_soon(t.list_id);
        if let Some(o) = old_list.filter(|o| *o != t.list_id) {
            self.sync_task_list_soon(o);
        }
        Ok(id)
    }

    pub fn delete_task(&self, id: i64) -> Result<()> {
        if let Some(t) = self.db(|s| s.task(id))? {
            self.check_writable(t.list_id)?;
        }
        let list = self.db(|s| s.remove_task(id))?;
        (self.notify)("tasks", "");
        if let Some(l) = list {
            self.sync_task_list_soon(l);
        }
        Ok(())
    }

    /// "Create task" from an email (design 5f "Created from email").
    pub fn task_from_message(&self, message_id: i64) -> Result<i64> {
        let m = self.db(|s| s.summary(message_id))?.ok_or_else(|| MailError::Other("message not found".into()))?;
        let t = Task {
            list_id: self.ensure_task_list()?,
            uid: uuid::Uuid::new_v4().to_string(),
            title: if m.subject.is_empty() { "Follow up".into() } else { m.subject.clone() },
            source_message: Some(message_id),
            source_subject: m.subject,
            source_from: if m.from.name.is_empty() { m.from.email } else { m.from.name },
            my_day: Some(today_str()),
            ..Default::default()
        };
        let id = self.db(|s| s.save_task(&t))?;
        (self.notify)("tasks", "");
        self.sync_task_list_soon(t.list_id);
        Ok(id)
    }

    /// Task reminders that are due now (shown like calendar reminders).
    pub fn due_task_reminders(&self) -> Result<Vec<Task>> {
        let t = now();
        let list: Vec<Task> = self.db(|s| {
            let mut st = s.conn.prepare(&format!("SELECT {COLS} FROM tasks WHERE reminder IS NOT NULL AND reminder <= ?1 AND reminder > ?1 - 600 AND completed IS NULL"))?;
            let rows = st.query_map(params![t], row)?;
            Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
        })?;
        let mut fired = self.fired.lock().unwrap();
        Ok(list.into_iter().filter(|x| fired.insert((-x.id, x.reminder.unwrap_or(0), 0))).collect())
    }

    /// Export a list as iCalendar VTODO (works with any CalDAV task app, Outlook import).
    pub fn export_tasks(&self, view: &str) -> Result<String> {
        let tasks = self.tasks(view)?;
        let mut out = String::from("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Clear//Clear Mail Mail//EN\r\n");
        let stamp = |ts: i64| chrono::Utc.timestamp_opt(ts, 0).single().map(|d| d.format("%Y%m%dT%H%M%SZ").to_string()).unwrap_or_default();
        for t in tasks {
            out.push_str("BEGIN:VTODO\r\n");
            out.push_str(&format!("UID:{}\r\nDTSTAMP:{}\r\nSUMMARY:{}\r\n", t.uid, stamp(now()), t.title.replace(',', "\\,").replace(';', "\\;")));
            if let Some(d) = t.due {
                out.push_str(&format!("DUE;VALUE=DATE:{}\r\n", chrono::Utc.timestamp_opt(d, 0).single().map(|x| x.format("%Y%m%d").to_string()).unwrap_or_default()));
            }
            if t.important {
                out.push_str("PRIORITY:1\r\n");
            }
            if let Some(c) = t.completed {
                out.push_str(&format!("STATUS:COMPLETED\r\nCOMPLETED:{}\r\n", stamp(c)));
            } else {
                out.push_str("STATUS:NEEDS-ACTION\r\n");
            }
            if !t.notes.is_empty() {
                out.push_str(&format!("DESCRIPTION:{}\r\n", t.notes.replace('\n', "\\n")));
            }
            out.push_str("END:VTODO\r\n");
        }
        out.push_str("END:VCALENDAR\r\n");
        Ok(out)
    }
}

fn today_str() -> String {
    today()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_add_dates() {
        let fri = NaiveDate::from_ymd_opt(2026, 11, 13).unwrap(); // Friday
        assert_eq!(parse_quick("Send board pack Friday", fri), ("Send board pack".into(), NaiveDate::from_ymd_opt(2026, 11, 20)));
        assert_eq!(parse_quick("Sună contabilul mâine", fri).1, NaiveDate::from_ymd_opt(2026, 11, 14));
        assert_eq!(parse_quick("Plata facturii pe 25.11", fri), ("Plata facturii".into(), NaiveDate::from_ymd_opt(2026, 11, 25)));
        assert_eq!(parse_quick("Renew domain 05/01", fri).1, NaiveDate::from_ymd_opt(2027, 1, 5));
        assert_eq!(parse_quick("Plan Q1 next week", fri).1, NaiveDate::from_ymd_opt(2026, 11, 16));
        assert_eq!(parse_quick("Just a note", fri), ("Just a note".into(), None));
    }

    #[tokio::test]
    async fn caldav_task_list_sync() {
        use crate::graph::tests::{mock_raw, RawHandler};
        use std::collections::HashMap;
        use std::sync::{Arc, Mutex};

        let nextcloud = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Nextcloud Tasks\r\nBEGIN:VTODO\r\nUID:nc-1\r\nCREATED:20261201T080000Z\r\nSUMMARY:Plata facturii ENEL\r\n\
DUE;VALUE=DATE:20261224\r\nCATEGORIES:Facturi\r\nSTATUS:NEEDS-ACTION\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
        // path → (etag, iCalendar)
        let store: Arc<Mutex<HashMap<String, (String, String)>>> = Arc::new(Mutex::new(HashMap::from([("/dav/cal/ana/tasks/nc-1.ics".to_string(), ("\"e1\"".to_string(), nextcloud.to_string()))])));
        let s2 = store.clone();
        let ms = |inner: String| format!(r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">{inner}</d:multistatus>"#);
        let handler: RawHandler = Arc::new(move |m, p, b| {
            let xml = vec![("Content-Type".to_string(), "application/xml".to_string())];
            let mut st = s2.lock().unwrap();
            match m {
                "PROPFIND" if b.contains("current-user-principal") => (207, ms(format!("<d:response><d:href>{p}</d:href><d:propstat><d:prop><d:current-user-principal><d:href>/dav/principals/ana/</d:href></d:current-user-principal></d:prop></d:propstat></d:response>")), xml),
                "PROPFIND" if b.contains("calendar-home-set") && !b.contains("resourcetype") => (207, ms("<d:response><d:href>/dav/principals/ana/</d:href><d:propstat><d:prop><c:calendar-home-set><d:href>/dav/cal/ana/</d:href></c:calendar-home-set><d:displayname>Ana</d:displayname></d:prop></d:propstat></d:response>".into()), xml),
                "PROPFIND" => {
                    let coll = |href: &str, name: &str, comp: &str| format!("<d:response><d:href>{href}</d:href><d:propstat><d:prop><d:resourcetype><d:collection/><c:calendar/></d:resourcetype><d:displayname>{name}</d:displayname><c:supported-calendar-component-set><c:comp name=\"{comp}\"/></c:supported-calendar-component-set></d:prop></d:propstat></d:response>");
                    (207, ms(format!("<d:response><d:href>/dav/cal/ana/</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop></d:propstat></d:response>{}{}", coll("/dav/cal/ana/personal/", "Personal", "VEVENT"), coll("/dav/cal/ana/tasks/", "Tasks", "VTODO"))), xml)
                }
                "REPORT" if b.contains("calendar-multiget") => {
                    let inner: String = st
                        .iter()
                        .filter(|(path, _)| b.contains(path.as_str()))
                        .map(|(path, (etag, ics))| format!("<d:response><d:href>{path}</d:href><d:propstat><d:prop><d:getetag>{}</d:getetag><c:calendar-data>{}</c:calendar-data></d:prop></d:propstat></d:response>", quick_xml::escape::escape(etag), quick_xml::escape::escape(ics)))
                        .collect();
                    (207, ms(inner), xml)
                }
                "REPORT" => {
                    assert!(b.contains("VTODO"));
                    let inner: String = st.iter().map(|(path, (etag, _))| format!("<d:response><d:href>{path}</d:href><d:propstat><d:prop><d:getetag>{}</d:getetag></d:prop></d:propstat></d:response>", quick_xml::escape::escape(etag))).collect();
                    (207, ms(inner), xml)
                }
                "PUT" => {
                    let n = st.len() + 2;
                    let etag = format!("\"e{n}\"");
                    st.insert(p.to_string(), (etag.clone(), b.to_string()));
                    (201, String::new(), vec![("ETag".into(), etag)])
                }
                "DELETE" => {
                    st.remove(p);
                    (204, String::new(), vec![])
                }
                "PROPPATCH" => (207, ms(String::new()), xml),
                _ => (404, String::new(), vec![]),
            }
        });
        let (base, log) = mock_raw(handler).await;
        let dir = tempfile::tempdir().unwrap();
        let e = MailEngine::open(dir.path(), Arc::new(|_: &str, _: &str| {}), Arc::new(|_: &crate::NewMailAlert| {})).unwrap();
        let srv = |host: &str| crate::model::ServerConfig { host: host.into(), port: 993, security: crate::model::Security::Tls };
        let cfg = crate::model::AccountConfig {
            email: "ana@firma.ro".into(),
            display_name: "Ana".into(),
            provider: "generic".into(),
            username: "ana".into(),
            imap: srv("mail.firma.ro"),
            smtp: srv("mail.firma.ro"),
            dav_url: format!("{base}/dav/"),
            protocol: "imap".into(),
        };
        let a = e.add_account(&cfg, "pw").unwrap();

        assert_eq!(e.discover_task_lists(&a.id).await.unwrap(), 1, "only the VTODO collection");
        let list = e.task_lists().unwrap().into_iter().find(|l| l.kind == "caldav").unwrap();
        assert_eq!(list.name, "Tasks");
        e.sync_task_list(list.id).await.unwrap();
        let view = format!("list:{}", list.id);
        let got = e.tasks(&view).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].title, "Plata facturii ENEL");
        assert_eq!(got[0].due, Some(chrono::Utc.with_ymd_and_hms(2026, 12, 24, 0, 0, 0).unwrap().timestamp()));

        // Completed and a new task in Clear Mail; the list renamed.
        let mut done = got[0].clone();
        done.completed = Some(chrono::Utc.with_ymd_and_hms(2026, 12, 20, 10, 0, 0).unwrap().timestamp());
        e.db(|s| s.save_task(&done)).unwrap();
        let new = Task { list_id: list.id, uid: "clear-7".into(), title: "Sună la bancă".into(), important: true, ..Default::default() };
        e.db(|s| s.save_task(&new)).unwrap();
        e.db(|s| {
            s.conn.execute("UPDATE task_lists SET name='Firmă', renamed=1 WHERE id=?1", params![list.id])?;
            Ok(())
        })
        .unwrap();
        e.sync_task_list(list.id).await.unwrap();
        {
            let st = store.lock().unwrap();
            let first = &st["/dav/cal/ana/tasks/nc-1.ics"].1;
            assert!(first.contains("STATUS:COMPLETED") && first.contains("CATEGORIES:Facturi") && first.contains("PRODID:-//Nextcloud Tasks"), "{first}");
            let created = &st["/dav/cal/ana/tasks/clear-7.ics"].1;
            assert!(created.contains("SUMMARY:Sună la bancă") && created.contains("PRIORITY:1"));
        }
        let calls = log.lock().unwrap().clone();
        assert!(calls.iter().any(|(m, p, b)| m == "PROPPATCH" && p == "/dav/cal/ana/tasks/" && b.as_str().is_some_and(|x| x.contains("Firmă"))));
        assert_eq!(e.db(|s| s.dirty_tasks(list.id)).unwrap().len(), 0);

        // Deleted in Clear Mail → DELETE on the server; deleted elsewhere → gone from Clear Mail.
        let first = e.tasks(&view).unwrap().into_iter().find(|t| t.uid == "nc-1").unwrap();
        e.db(|s| s.remove_task(first.id)).unwrap();
        store.lock().unwrap().remove("/dav/cal/ana/tasks/clear-7.ics");
        e.sync_task_list(list.id).await.unwrap();
        assert!(store.lock().unwrap().is_empty());
        assert!(e.tasks(&view).unwrap().is_empty());
        // A read-only list refuses edits.
        e.db(|s| {
            s.conn.execute("UPDATE task_lists SET read_only=1 WHERE id=?1", params![list.id])?;
            Ok(())
        })
        .unwrap();
        assert!(e.save_task(&Task { list_id: list.id, title: "x".into(), ..Default::default() }).is_err());
    }
}
