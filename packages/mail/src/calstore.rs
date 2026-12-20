//! Calendar tables: calendars (local, CalDAV, ICS subscriptions, shared) and events (parsed iCalendar).
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::ical::Event;
use crate::store::Store;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CalendarInfo {
    pub id: i64,
    /// None = "On this computer" (local) or a standalone subscription.
    pub account_id: Option<String>,
    pub name: String,
    /// CSS colour (design: oklch(0.72 0.11 H)).
    pub color: String,
    pub url: String,
    /// "local" | "caldav" | "graph" (Microsoft 365 connector) | "subscription"
    pub kind: String,
    /// Owner's name/email for calendars shared with me.
    pub owner: String,
    /// "owner" | "edit" | "read" | "freebusy"
    pub permission: String,
    pub shared: bool,
    pub visible: bool,
}

impl CalendarInfo {
    /// Changes are kept as "dirty" and pushed to a server (CalDAV or Microsoft Graph).
    pub fn synced(&self) -> bool {
        self.kind == "caldav" || self.kind == "graph"
    }
}

#[derive(Debug, Clone)]
pub struct StoredEvent {
    pub id: i64,
    pub calendar_id: i64,
    pub href: Option<String>,
    pub etag: Option<String>,
    pub event: Event,
    pub dirty: bool,
    pub deleted: bool,
}

/// Design palette: oklch(0.72 0.11 H) with H = 289 own, 190 team, 60 colleague, 145 sales, 20 rooms, 330 personal.
pub const HUES: [u16; 6] = [289, 190, 60, 145, 20, 330];

pub fn color_for(index: usize) -> String {
    format!("oklch(0.72 0.11 {})", HUES[index % HUES.len()])
}

fn row_cal(r: &rusqlite::Row) -> rusqlite::Result<CalendarInfo> {
    Ok(CalendarInfo {
        id: r.get(0)?,
        account_id: r.get(1)?,
        name: r.get(2)?,
        color: r.get(3)?,
        url: r.get(4)?,
        kind: r.get(5)?,
        owner: r.get(6)?,
        permission: r.get(7)?,
        shared: r.get(8)?,
        visible: r.get(9)?,
    })
}

const CAL_COLS: &str = "id,account_id,name,color,url,kind,owner,permission,shared,visible";

impl Store {
    pub fn calendars(&self) -> Result<Vec<CalendarInfo>> {
        let mut st = self.conn.prepare(&format!("SELECT {CAL_COLS} FROM calendars ORDER BY shared, position, id"))?;
        let rows = st.query_map([], row_cal)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn calendar(&self, id: i64) -> Result<Option<CalendarInfo>> {
        Ok(self.conn.query_row(&format!("SELECT {CAL_COLS} FROM calendars WHERE id=?1"), params![id], row_cal).optional()?)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn add_calendar(&self, account_id: Option<&str>, name: &str, color: &str, url: &str, kind: &str, owner: &str, permission: &str, shared: bool) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO calendars (account_id,name,color,url,kind,owner,permission,shared,position)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,(SELECT COALESCE(MAX(position)+1,0) FROM calendars))",
            params![account_id, name, color, url, kind, owner, permission, shared],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Insert or refresh a CalDAV calendar found by discovery (keeps the user's colour and visibility).
    #[allow(clippy::too_many_arguments)]
    pub fn upsert_remote_calendar(&self, account_id: &str, url: &str, name: &str, color: Option<&str>, owner: &str, permission: &str, shared: bool) -> Result<i64> {
        self.upsert_remote_calendar_kind(account_id, url, name, color, owner, permission, shared, "caldav")
    }

    /// Same for any server kind ("caldav", "graph": `url` is then the Graph calendar id).
    #[allow(clippy::too_many_arguments)]
    pub fn upsert_remote_calendar_kind(&self, account_id: &str, url: &str, name: &str, color: Option<&str>, owner: &str, permission: &str, shared: bool, kind: &str) -> Result<i64> {
        let existing: Option<i64> = self
            .conn
            .query_row("SELECT id FROM calendars WHERE account_id=?1 AND url=?2", params![account_id, url], |r| r.get(0))
            .optional()?;
        match existing {
            Some(id) => {
                self.conn.execute(
                    "UPDATE calendars SET name=?2, owner=?3, permission=?4, shared=?5 WHERE id=?1",
                    params![id, name, owner, permission, shared],
                )?;
                Ok(id)
            }
            None => {
                let n: i64 = self.conn.query_row("SELECT COUNT(*) FROM calendars", [], |r| r.get(0))?;
                let c = color.map(String::from).unwrap_or_else(|| color_for(n as usize));
                self.add_calendar(Some(account_id), name, &c, url, kind, owner, permission, shared)
            }
        }
    }

    pub fn update_calendar(&self, id: i64, name: Option<&str>, color: Option<&str>, visible: Option<bool>) -> Result<()> {
        if let Some(v) = name {
            self.conn.execute("UPDATE calendars SET name=?2 WHERE id=?1", params![id, v])?;
        }
        if let Some(v) = color {
            self.conn.execute("UPDATE calendars SET color=?2 WHERE id=?1", params![id, v])?;
        }
        if let Some(v) = visible {
            self.conn.execute("UPDATE calendars SET visible=?2 WHERE id=?1", params![id, v])?;
        }
        Ok(())
    }

    pub fn delete_calendar(&self, id: i64) -> Result<()> {
        self.conn.execute("DELETE FROM calendars WHERE id=?1", params![id])?;
        Ok(())
    }

    pub fn calendar_ctag(&self, id: i64) -> Result<Option<String>> {
        Ok(self.conn.query_row("SELECT ctag FROM calendars WHERE id=?1", params![id], |r| r.get(0)).optional()?.flatten())
    }

    pub fn set_calendar_ctag(&self, id: i64, ctag: Option<&str>) -> Result<()> {
        self.conn.execute("UPDATE calendars SET ctag=?2 WHERE id=?1", params![id, ctag])?;
        Ok(())
    }

    // ── events ──────────────────────────────────────────────────────────────

    /// Insert or replace an event (matched by calendar + UID + RECURRENCE-ID). Returns its id.
    pub fn put_event(&self, calendar_id: i64, e: &Event, href: Option<&str>, etag: Option<&str>, dirty: bool) -> Result<i64> {
        // Recurring masters cover an open-ended range; the end column is a generous bound for range queries.
        let end = if e.rrule.is_some() { i64::MAX / 2 } else { e.end.max(e.start) };
        let rid = e.recurrence_id.unwrap_or(0);
        self.conn.execute(
            "INSERT INTO events (calendar_id,uid,recurrence_id,href,etag,json,start,end,recurring,dirty,deleted)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,0)
             ON CONFLICT(calendar_id,uid,recurrence_id) DO UPDATE SET
               href=COALESCE(excluded.href, href), etag=COALESCE(excluded.etag, etag), json=excluded.json,
               start=excluded.start, end=excluded.end, recurring=excluded.recurring, dirty=excluded.dirty, deleted=0",
            params![calendar_id, e.uid, rid, href, etag, serde_json::to_string(e).unwrap_or_default(), e.start, end, e.rrule.is_some(), dirty],
        )?;
        Ok(self.conn.query_row(
            "SELECT id FROM events WHERE calendar_id=?1 AND uid=?2 AND recurrence_id=?3",
            params![calendar_id, e.uid, rid],
            |r| r.get(0),
        )?)
    }

    fn row_event(r: &rusqlite::Row) -> rusqlite::Result<StoredEvent> {
        let json: String = r.get(4)?;
        Ok(StoredEvent {
            id: r.get(0)?,
            calendar_id: r.get(1)?,
            href: r.get(2)?,
            etag: r.get(3)?,
            event: serde_json::from_str(&json).unwrap_or_default(),
            dirty: r.get(5)?,
            deleted: r.get(6)?,
        })
    }

    pub fn event(&self, id: i64) -> Result<Option<StoredEvent>> {
        Ok(self
            .conn
            .query_row("SELECT id,calendar_id,href,etag,json,dirty,deleted FROM events WHERE id=?1", params![id], Self::row_event)
            .optional()?)
    }

    /// Events (masters and exceptions) that may overlap [from, to) in the given calendars.
    pub fn events_between(&self, calendar_ids: &[i64], from: i64, to: i64) -> Result<Vec<StoredEvent>> {
        if calendar_ids.is_empty() {
            return Ok(vec![]);
        }
        let ids = calendar_ids.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(",");
        let mut st = self.conn.prepare(&format!(
            "SELECT id,calendar_id,href,etag,json,dirty,deleted FROM events
             WHERE deleted=0 AND calendar_id IN ({ids}) AND start < ?2 AND end > ?1 - 86400"
        ))?;
        let rows = st.query_map(params![from, to], Self::row_event)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// All events with this UID across calendars (to find an invitation already in the calendar).
    pub fn events_by_uid(&self, uid: &str) -> Result<Vec<StoredEvent>> {
        let mut st = self.conn.prepare("SELECT id,calendar_id,href,etag,json,dirty,deleted FROM events WHERE uid=?1 AND deleted=0")?;
        let rows = st.query_map(params![uid], Self::row_event)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn calendar_events(&self, calendar_id: i64) -> Result<Vec<StoredEvent>> {
        let mut st = self.conn.prepare("SELECT id,calendar_id,href,etag,json,dirty,deleted FROM events WHERE calendar_id=?1")?;
        let rows = st.query_map(params![calendar_id], Self::row_event)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Mark for deletion (kept until the server confirms, for CalDAV) or delete outright.
    pub fn delete_event(&self, id: i64, keep_for_sync: bool) -> Result<()> {
        if keep_for_sync {
            self.conn.execute("UPDATE events SET deleted=1, dirty=1 WHERE id=?1", params![id])?;
        } else {
            self.conn.execute("DELETE FROM events WHERE id=?1", params![id])?;
        }
        Ok(())
    }

    pub fn purge_event(&self, id: i64) -> Result<()> {
        self.conn.execute("DELETE FROM events WHERE id=?1", params![id])?;
        Ok(())
    }

    pub fn set_event_synced(&self, id: i64, href: &str, etag: Option<&str>) -> Result<()> {
        self.conn.execute("UPDATE events SET href=?2, etag=?3, dirty=0 WHERE id=?1", params![id, href, etag])?;
        Ok(())
    }

    pub fn dirty_events(&self, calendar_id: i64) -> Result<Vec<StoredEvent>> {
        let mut st = self.conn.prepare("SELECT id,calendar_id,href,etag,json,dirty,deleted FROM events WHERE calendar_id=?1 AND dirty=1")?;
        let rows = st.query_map(params![calendar_id], Self::row_event)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }
}
