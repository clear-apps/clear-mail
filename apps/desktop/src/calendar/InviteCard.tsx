import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { cal, PLATFORMS, type CalendarInfo, type InviteInfo, type Reminder } from "./api";
import { allDayDate, fromInputs, fromTs, hm, toDateInput, toTimeInput, ts } from "./dates";
import { openJoin } from "./CalendarApp";

/** RSVP card for invitations in the reading pane (design 6a). */
export function InviteCard({ messageId }: { messageId: number }) {
  const { t } = useTranslation();
  const [info, setInfo] = useState<InviteInfo | null>(null);
  const [calendars, setCalendars] = useState<CalendarInfo[]>([]);
  const [target, setTarget] = useState<number | null>(null);
  const [sendReply, setSendReply] = useState(true);
  const [busy, setBusy] = useState(false);
  const [done, setDone] = useState<string | null>(null);
  const [proposing, setProposing] = useState<{ date: string; from: string; to: string } | null>(null);

  useEffect(() => {
    let stale = false;
    setInfo(null);
    setDone(null);
    setProposing(null);
    void cal.invite(messageId).then(async (i) => {
      if (stale || !i) return;
      setInfo(i);
      // Organizer side: answers and cancellations are applied automatically, like Outlook.
      if (i.method === "REPLY" && i.existingEventId) void cal.applyItip(messageId);
    });
    void cal.calendars().then((c) => !stale && setCalendars(c.filter((x) => (x.permission === "owner" || x.permission === "edit") && x.kind !== "subscription")));
    return () => {
      stale = true;
    };
  }, [messageId]);

  if (!info) return null;
  const e = info.event;
  const start = e.allDay ? allDayDate(e.start) : fromTs(e.start);
  const p = e.platform ? PLATFORMS[e.platform] : null;
  const tz = Intl.DateTimeFormat().resolvedOptions().timeZone;
  const others = e.attendees.filter((a) => a.email !== e.organizer?.email);
  const status = done ?? info.myStatus;

  const respond = async (partstat: string) => {
    setBusy(true);
    try {
      await cal.respond(messageId, partstat, target, sendReply);
      setDone(partstat);
    } finally {
      setBusy(false);
    }
  };

  const conflict = info.conflicts[0];
  const later = conflict ? Math.max(conflict.end, e.start) : null;

  if (info.method === "REPLY" && info.replied) {
    return (
      <div className="ck-invite ck-invite-small">
        <i className={`ph ${info.replied.partstat === "ACCEPTED" ? "ph-check-circle" : info.replied.partstat === "DECLINED" ? "ph-x-circle" : "ph-question"}`} />
        {t(`calendar.invite.replied.${info.replied.partstat}`, { name: info.replied.name || info.replied.email, defaultValue: info.replied.partstat })}
        <span className="mk-muted">· {e.summary}</span>
      </div>
    );
  }

  if (info.method === "CANCEL") {
    return (
      <div className="ck-invite ck-invite-small">
        <i className="ph ph-calendar-x" />
        <span>{t("calendar.invite.cancelled", { title: e.summary })}</span>
        {info.existingEventId && !done && (
          <button
            type="button"
            className="btn btn-secondary"
            onClick={async () => {
              await cal.applyItip(messageId);
              setDone("REMOVED");
            }}
          >
            {t("calendar.invite.remove")}
          </button>
        )}
        {done === "REMOVED" && <span className="mk-muted">{t("calendar.invite.removed")}</span>}
      </div>
    );
  }

  return (
    <div className="ck-invite">
      <div className="ck-invite-top">
        <div className="ck-date-tile">
          <div className="ck-tile-dow">{start.toLocaleDateString("en-GB", { weekday: "short" })}</div>
          <div className="ck-tile-num">{start.getDate()}</div>
          <div className="ck-tile-mon">{start.toLocaleDateString("en-GB", { month: "short" })}</div>
        </div>
        <div className="ck-invite-main">
          <div className="ck-invite-title">{e.summary}</div>
          <div className="ck-invite-when">
            {e.allDay ? t("calendar.allDay") : `${hm(e.start)} – ${hm(e.end)}`} · {tz}
            {e.organizer && ` · ${t("calendar.organizer", { name: e.organizer.name || e.organizer.email })}`}
          </div>
          {others.length > 0 && (
            <div className="ck-invite-who">
              <i className="ph ph-users" />
              {others.slice(0, 3).map((a) => a.name || a.email).join(", ")}
              {others.length > 3 ? ` + ${others.length - 3}` : ""}
            </div>
          )}
          {e.rrule && <span className="tag tag-neutral">{t("calendar.recurring")}</span>}
        </div>
      </div>
      {e.joinUrl && (
        <div className="ck-invite-platform">
          <span className="mk-mono">{p?.[0] ?? "V"}</span>
          <div className="ck-join-text">
            <div>{t("calendar.onlineMeeting", { platform: p?.[1] ?? t("calendar.video") })}</div>
            <div className="mk-muted">{t("calendar.invite.joinHint")}</div>
          </div>
          <button type="button" className="btn btn-secondary" onClick={() => openJoin(e.joinUrl!)}>
            <i className="ph ph-video-camera" />
            {t("calendar.join")}
          </button>
        </div>
      )}
      {conflict && (
        <div className="ck-invite-conflict">
          <i className="ph ph-warning" />
          {t("calendar.invite.overlaps")} <b>{conflict.summary}</b> {hm(conflict.start)}
          {later && later !== e.start && (
            <button
              type="button"
              className="mk-link"
              onClick={() => {
                const s = fromTs(later);
                setProposing({ date: toDateInput(s), from: toTimeInput(s), to: toTimeInput(fromTs(later + (e.end - e.start))) });
              }}
            >
              · {t("calendar.invite.proposeAt", { time: hm(later) })}
            </button>
          )}
        </div>
      )}
      {proposing ? (
        <div className="ck-invite-actions">
          <input className="input" type="date" value={proposing.date} onChange={(x) => setProposing({ ...proposing, date: x.target.value })} aria-label="date" />
          <input className="input" type="time" value={proposing.from} onChange={(x) => setProposing({ ...proposing, from: x.target.value })} aria-label="from" />
          <input className="input" type="time" value={proposing.to} onChange={(x) => setProposing({ ...proposing, to: x.target.value })} aria-label="to" />
          <button
            type="button"
            className="btn btn-primary"
            disabled={busy}
            onClick={async () => {
              setBusy(true);
              try {
                await cal.propose(messageId, ts(fromInputs(proposing.date, proposing.from)), ts(fromInputs(proposing.date, proposing.to)));
                setDone("PROPOSED");
                setProposing(null);
              } finally {
                setBusy(false);
              }
            }}
          >
            {t("calendar.invite.sendProposal")}
          </button>
          <button type="button" className="btn btn-ghost" onClick={() => setProposing(null)}>
            {t("common.cancel")}
          </button>
        </div>
      ) : (
        <div className="ck-invite-actions">
          {(["ACCEPTED", "TENTATIVE", "DECLINED"] as const).map((ps) => (
            <button key={ps} type="button" className={`btn ${ps === "ACCEPTED" ? "btn-primary" : "btn-secondary"}`} aria-pressed={status === ps} disabled={busy} onClick={() => void respond(ps)}>
              <i className={`ph ${ps === "ACCEPTED" ? "ph-check" : ps === "TENTATIVE" ? "ph-question" : "ph-x"}`} />
              {t(`calendar.invite.${ps}`)}
            </button>
          ))}
          <button
            type="button"
            className="btn btn-ghost"
            onClick={() => setProposing({ date: toDateInput(start), from: toTimeInput(fromTs(e.start)), to: toTimeInput(fromTs(e.end)) })}
          >
            <i className="ph ph-clock-clockwise" />
            {t("calendar.invite.propose")}
          </button>
          <span className="ck-invite-opts">
            <label className="ck-check">
              <input type="checkbox" checked={sendReply} onChange={(x) => setSendReply(x.target.checked)} />
              {t("calendar.invite.sendResponse")}
            </label>
            {!info.existingEventId && calendars.length > 1 && (
              <select className="ck-cal-select" value={target ?? ""} onChange={(x) => setTarget(x.target.value ? Number(x.target.value) : null)} aria-label={t("calendar.invite.addTo")}>
                <option value="">{t("calendar.invite.defaultCal")}</option>
                {calendars.map((c) => (
                  <option key={c.id} value={c.id}>
                    {t("calendar.invite.addToCal", { name: c.name })}
                  </option>
                ))}
              </select>
            )}
          </span>
        </div>
      )}
      {status && status !== "NEEDS-ACTION" && (
        <div className="ck-invite-status">
          <i className="ph ph-check-circle" />
          {t(`calendar.invite.status.${status}`, { defaultValue: status })}
        </div>
      )}
    </div>
  );
}

/** "Starting in 1 min · Join now" (design 6b). */
export function ReminderToast({ r, onClose }: { r: Reminder; onClose: () => void }) {
  const { t } = useTranslation();
  const p = r.platform ? PLATFORMS[r.platform] : null;
  return (
    <div className="ck-reminder" role="alert">
      <i className="ph ph-bell-ringing" />
      <div className="ck-reminder-text">
        <div className="ck-reminder-title">
          {r.minutes <= 1 ? t("calendar.reminder.now") : t("calendar.reminder.in", { n: r.minutes })} · {r.summary}
        </div>
        <div className="mk-muted">{[p?.[1], r.location].filter(Boolean).join(" · ") || hm(r.start)}</div>
      </div>
      {r.joinUrl && (
        <button
          type="button"
          className="btn btn-primary"
          onClick={() => {
            openJoin(r.joinUrl!);
            onClose();
          }}
        >
          {t("calendar.reminder.joinNow")}
        </button>
      )}
      <button type="button" className="btn btn-ghost" onClick={onClose}>
        {t("calendar.reminder.dismiss")}
      </button>
    </div>
  );
}
