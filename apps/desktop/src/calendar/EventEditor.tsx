import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { mail, type Contact } from "../mail/api";
import { initials } from "../mail/format";
import { cal, PLATFORMS, type Attendee, type CalendarInfo, type EventDetail, type EventInput, type FreeBusy } from "./api";
import { DAY, addDays, fromInputs, fromTs, hm, longDate, startOfDay, toDateInput, toTimeInput, ts, utcMidnight, allDayDate } from "./dates";

export interface EditorSeed {
  start: Date;
  end: Date;
  allDay: boolean;
  calendarId?: number;
  attendees?: { name: string; email: string }[];
  summary?: string;
}

const REPEAT: [string, string | null][] = [
  ["none", null],
  ["daily", "FREQ=DAILY"],
  ["weekdays", "FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR"],
  ["weekly", "FREQ=WEEKLY"],
  ["monthly", "FREQ=MONTHLY"],
  ["yearly", "FREQ=YEARLY"],
];

/** Clear Meet links: Jitsi-compatible. The base URL becomes the company's own Jitsi when the Clear server runs one. */
const MEET_BASE = "https://meet.jit.si";
const meetLink = () => `${MEET_BASE}/Clear-${Math.random().toString(36).slice(2, 8)}-${Math.random().toString(36).slice(2, 8)}`;

export function AttendeeInput({ value, onChange }: { value: Attendee[]; onChange: (v: Attendee[]) => void }) {
  const { t } = useTranslation();
  const [text, setText] = useState("");
  const [sugg, setSugg] = useState<Contact[]>([]);
  useEffect(() => {
    if (!text.trim()) return setSugg([]);
    let stale = false;
    void mail.contacts(text.trim()).then((c) => !stale && setSugg(c.filter((x) => !value.some((v) => v.email === x.email))));
    return () => {
      stale = true;
    };
  }, [text, value]);
  const add = (email: string, name = "") => {
    if (!/^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(email)) return;
    onChange([...value, { email, name, partstat: "NEEDS-ACTION", role: "REQ-PARTICIPANT", cutype: "INDIVIDUAL" }]);
    setText("");
    setSugg([]);
  };
  return (
    <div className="ck-attendees">
      {value.map((a, i) => (
        <span key={a.email} className="ck-att-chip" title={`${a.email} · ${a.partstat}`}>
          <span className="ck-att-ini">{initials({ name: a.name, email: a.email })}</span>
          {a.name || a.email}
          <span className="ck-att-role">{a.cutype === "ROOM" ? t("calendar.editor.room") : a.role === "OPT-PARTICIPANT" ? t("calendar.editor.optional") : ""}</span>
          <button type="button" aria-label="remove" onClick={() => onChange(value.filter((_, j) => j !== i))}>
            <i className="ph ph-x" />
          </button>
        </span>
      ))}
      <input
        className="mk-c-input"
        value={text}
        placeholder={value.length ? "" : t("calendar.editor.addPeople")}
        onChange={(e) => setText(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter" || e.key === "," || e.key === ";") {
            e.preventDefault();
            if (sugg[0]) add(sugg[0].email, sugg[0].name);
            else add(text.trim());
          }
          if (e.key === "Backspace" && !text && value.length) onChange(value.slice(0, -1));
        }}
        onBlur={() => setTimeout(() => text.trim() && add(text.trim()), 150)}
      />
      {sugg.length > 0 && (
        <div className="mk-menu mk-sugg">
          {sugg.map((c) => (
            <button
              key={c.email}
              type="button"
              onMouseDown={(e) => {
                e.preventDefault();
                add(c.email, c.name);
              }}
            >
              <span>{c.name || c.email}</span>
              <span className="mk-sugg-mail">{c.email}</span>
            </button>
          ))}
        </div>
      )}
    </div>
  );
}

/** Scheduling assistant (design 5b): free/busy per attendee and room, selected slot, suggested times. */
function Scheduler({
  day,
  rows,
  start,
  end,
  onDay,
  onPick,
}: {
  day: Date;
  rows: { email: string; name: string; role: string }[];
  start: number;
  end: number;
  onDay: (d: Date) => void;
  onPick: (start: number) => void;
}) {
  const { t } = useTranslation();
  const [fb, setFb] = useState<FreeBusy[]>([]);
  const [sugg, setSugg] = useState<number[]>([]);
  const from = ts(startOfDay(day)) + 8 * 3600;
  const span = 10 * 3600; // 08:00–18:00, working hours
  const emails = rows.map((r) => r.email);
  const key = emails.join(",");
  useEffect(() => {
    let stale = false;
    void cal.freeBusy(emails, from, from + span).then((r) => !stale && setFb(r));
    void cal.suggest(emails, ts(startOfDay(day)), Math.max(15, Math.round((end - start) / 60))).then((r) => !stale && setSugg(r));
    return () => {
      stale = true;
    };
  }, [key, from, end - start]); // eslint-disable-line react-hooks/exhaustive-deps
  const pct = (t0: number) => Math.max(0, Math.min(100, ((t0 - from) / span) * 100));
  return (
    <div className="ck-sched">
      <div className="ck-sched-head">
        <span className="ck-sched-title">{t("calendar.editor.assistant")}</span>
        <span className="mk-muted">{t("calendar.editor.workingHours", { day: longDate(day) })}</span>
        <span className="ck-sched-nav">
          <button type="button" className="mk-icon" onClick={() => onDay(addDays(day, -1))}>
            <i className="ph ph-caret-left" />
          </button>
          <button type="button" className="mk-icon" onClick={() => onDay(addDays(day, 1))}>
            <i className="ph ph-caret-right" />
          </button>
        </span>
      </div>
      <div className="ck-sugg">
        {sugg.map((s) => (
          <button key={s} type="button" className="ck-sugg-chip" data-on={s === start} onClick={() => onPick(s)}>
            <i className="ph ph-sparkle" />
            <b>{hm(s)}</b>
            <span>{t("calendar.editor.everyoneFree")}</span>
          </button>
        ))}
        {sugg.length === 0 && <span className="mk-muted">{t("calendar.editor.noSuggestion")}</span>}
      </div>
      <div className="ck-sched-grid">
        <span />
        <div className="ck-sched-hours">
          {Array.from({ length: 10 }, (_, i) => (
            <span key={i}>{String(8 + i).padStart(2, "0")}</span>
          ))}
        </div>
        {rows.map((r) => {
          const f = fb.find((x) => x.email === r.email);
          return [
            <div key={`${r.email}-n`} className="ck-sched-who">
              <span className="ck-att-ini">{initials({ name: r.name, email: r.email })}</span>
              <div>
                <div className="ck-sched-name">{r.name || r.email}</div>
                <div className="ck-sched-role">{f && !f.known ? t("calendar.editor.noFreeBusy") : r.role}</div>
              </div>
            </div>,
            <div
              key={`${r.email}-g`}
              className="ck-sched-row"
              onClick={(e) => {
                const rect = e.currentTarget.getBoundingClientRect();
                const ratio = (e.clientX - rect.left) / rect.width;
                const t0 = from + Math.round((ratio * span) / 1800) * 1800;
                onPick(t0);
              }}
            >
              <div className="ck-sched-sel" style={{ left: `${pct(start)}%`, width: `${pct(end) - pct(start)}%` }} />
              {f?.blocks.map((b, i) => (
                <div key={i} className="ck-busy" data-status={b.status} style={{ left: `${pct(b.start)}%`, width: `${Math.max(1, pct(b.end) - pct(b.start))}%` }}>
                  {b.label}
                </div>
              ))}
            </div>,
          ];
        })}
      </div>
      <div className="ck-legend">
        <span>
          <i className="ck-l-busy" />
          {t("calendar.editor.busy")}
        </span>
        <span>
          <i className="ck-l-tent" />
          {t("calendar.editor.tentative")}
        </span>
        <span>
          <i className="ck-l-oof" />
          {t("calendar.editor.oof")}
        </span>
        <span className="ck-legend-note">{t("calendar.editor.freeBusySource")}</span>
      </div>
    </div>
  );
}

/** New / edit meeting (design 5b). */
export function EventEditor({
  calendars,
  seed,
  existing,
  meEmail,
  onClose,
  onSaved,
}: {
  calendars: CalendarInfo[];
  seed: EditorSeed | null;
  existing: EventDetail | null;
  meEmail: string;
  onClose: () => void;
  onSaved: (msg: string) => void;
}) {
  const { t } = useTranslation();
  const writable = calendars.filter((c) => (c.permission === "owner" || c.permission === "edit") && c.kind !== "subscription");
  const e = existing?.event;
  const initStart = e ? (e.allDay ? allDayDate(e.start) : fromTs(e.start)) : seed!.start;
  const initEnd = e ? (e.allDay ? allDayDate(e.end) : fromTs(e.end)) : seed!.end;
  const [summary, setSummary] = useState(e?.summary ?? seed?.summary ?? "");
  const [attendees, setAttendees] = useState<Attendee[]>(
    e?.attendees.filter((a) => a.cutype !== "ROOM") ??
      (seed?.attendees ?? []).map((a) => ({ email: a.email, name: a.name, partstat: "NEEDS-ACTION", role: "REQ-PARTICIPANT", cutype: "INDIVIDUAL" })),
  );
  const [rooms, setRooms] = useState<Attendee[]>(e?.attendees.filter((a) => a.cutype === "ROOM") ?? []);
  const [date, setDate] = useState(toDateInput(initStart));
  const [from, setFrom] = useState(toTimeInput(initStart));
  const [to, setTo] = useState(toTimeInput(initEnd));
  const [endDate, setEndDate] = useState(toDateInput(e?.allDay || seed?.allDay ? addDays(initEnd, -1) : initEnd));
  const [allDay, setAllDay] = useState(e?.allDay ?? seed?.allDay ?? false);
  const [calendarId, setCalendarId] = useState(existing?.calendar.id ?? seed?.calendarId ?? writable[0]?.id);
  const [location, setLocation] = useState(e?.location ?? "");
  const [repeat, setRepeat] = useState(REPEAT.find(([, r]) => r && e?.rrule?.startsWith(r))?.[0] ?? (e?.rrule ? "custom" : "none"));
  const [joinUrl, setJoinUrl] = useState(e?.joinUrl ?? "");
  const [alarm, setAlarm] = useState<number | null>(e ? e.alarmMinutes : 15);
  const [show, setShow] = useState(e?.busyStatus ?? (e?.transp === "TRANSPARENT" ? "FREE" : "BUSY"));
  const [priv, setPriv] = useState(e?.class === "PRIVATE");
  const [desc, setDesc] = useState(e?.description ?? "");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);

  const start = allDay ? fromInputs(date, "00:00") : fromInputs(date, from);
  const end = allDay ? addDays(fromInputs(endDate, "00:00"), 1) : fromInputs(date, to);
  const others = [...attendees, ...rooms].filter((a) => a.email.toLowerCase() !== meEmail.toLowerCase());
  const sendable = others.length > 0 && (existing ? existing.organizerIsMe : true);
  const rows = useMemo(
    () => [
      { email: meEmail, name: t("mail.you"), role: t("calendar.editor.organizer") },
      ...attendees.map((a) => ({ email: a.email, name: a.name, role: a.role === "OPT-PARTICIPANT" ? t("calendar.editor.optional") : t("calendar.editor.required") })),
      ...rooms.map((a) => ({ email: a.email, name: a.name, role: t("calendar.editor.room") })),
    ],
    [attendees, rooms, meEmail, t],
  );

  const save = async (send: boolean) => {
    if (!calendarId) return setErr(t("calendar.editor.noCalendar"));
    if (!allDay && end <= start) return setErr(t("calendar.editor.endBeforeStart"));
    setBusy(true);
    setErr(null);
    const rrule = repeat === "custom" ? e?.rrule ?? null : REPEAT.find(([k]) => k === repeat)?.[1] ?? null;
    const input: EventInput = {
      calendarId,
      summary: summary.trim() || t("calendar.editor.untitled"),
      location: location || rooms.map((r) => r.name || r.email).join(", "),
      description: desc,
      start: allDay ? utcMidnight(start) : ts(start),
      end: allDay ? utcMidnight(end) : ts(end),
      allDay,
      rrule,
      attendees: [...attendees, ...rooms],
      alarmMinutes: alarm,
      transp: show === "FREE" ? "TRANSPARENT" : "OPAQUE",
      class: priv ? "PRIVATE" : "PUBLIC",
      joinUrl: joinUrl || null,
      busyStatus: show,
    };
    try {
      await cal.save(input, existing?.id ?? null, send);
      onSaved(send ? t(existing ? "calendar.toast.updateSent" : "calendar.toast.invitesSent") : t("calendar.toast.saved"));
    } catch (x) {
      setErr(String(x));
    } finally {
      setBusy(false);
    }
  };

  const platform = joinUrl ? Object.entries(PLATFORMS).find(([k]) => joinUrl.includes(k === "meet" ? "meet.google" : k === "jitsi" ? "jit.si" : k))?.[1][1] : null;

  return (
    <div className="dialog-backdrop mk-setup-backdrop" onMouseDown={(x) => x.target === x.currentTarget && onClose()}>
      <div className="ck-editor" role="dialog" aria-label={t("calendar.editor.newMeeting")}>
        <div className="ck-editor-form">
          <div className="ck-editor-head">
            <span className="ck-editor-title">{existing ? t("calendar.editor.edit") : others.length ? t("calendar.editor.newMeeting") : t("calendar.newEvent")}</span>
            <select className="ck-cal-select tag tag-neutral" value={calendarId} onChange={(x) => setCalendarId(Number(x.target.value))} aria-label={t("calendar.editor.calendar")}>
              {writable.map((c) => (
                <option key={c.id} value={c.id}>
                  {c.name}
                </option>
              ))}
            </select>
            <button type="button" className="mk-icon" onClick={onClose} aria-label={t("common.close")}>
              <i className="ph ph-x" />
            </button>
          </div>
          <div className="field">
            <label htmlFor="ev-title">{t("calendar.editor.title")}</label>
            <input id="ev-title" className="input" autoFocus value={summary} onChange={(x) => setSummary(x.target.value)} />
          </div>
          <div className="field">
            <label>{t("calendar.editor.attendees")}</label>
            <AttendeeInput value={attendees} onChange={setAttendees} />
          </div>
          <div className="ck-two">
            <div className="field">
              <label htmlFor="ev-date">{t("calendar.editor.date")}</label>
              <input id="ev-date" className="input" type="date" value={date} onChange={(x) => setDate(x.target.value)} />
            </div>
            {allDay ? (
              <div className="field">
                <label htmlFor="ev-end">{t("calendar.editor.until")}</label>
                <input id="ev-end" className="input" type="date" value={endDate} min={date} onChange={(x) => setEndDate(x.target.value)} />
              </div>
            ) : (
              <div className="field">
                <label>{t("calendar.editor.time")}</label>
                <div className="ck-time">
                  <input aria-label="start" className="input" type="time" step={900} value={from} onChange={(x) => {
                    const dur = fromInputs(date, to).getTime() - fromInputs(date, from).getTime();
                    setFrom(x.target.value);
                    setTo(toTimeInput(new Date(fromInputs(date, x.target.value).getTime() + Math.max(dur, 15 * 60_000))));
                  }} />
                  <span>–</span>
                  <input aria-label="end" className="input" type="time" step={900} value={to} onChange={(x) => setTo(x.target.value)} />
                </div>
              </div>
            )}
          </div>
          <label className="ck-check">
            <input type="checkbox" checked={allDay} onChange={(x) => setAllDay(x.target.checked)} />
            {t("calendar.allDay")}
          </label>
          <div className="ck-two">
            <div className="field">
              <label>{t("calendar.editor.room")}</label>
              <AttendeeInput value={rooms} onChange={(v) => setRooms(v.map((r) => ({ ...r, cutype: "ROOM", role: "NON-PARTICIPANT" })))} />
            </div>
            <div className="field">
              <label htmlFor="ev-rep">{t("calendar.editor.repeat")}</label>
              <select id="ev-rep" className="input" value={repeat} onChange={(x) => setRepeat(x.target.value)}>
                {REPEAT.map(([k]) => (
                  <option key={k} value={k}>
                    {t(`calendar.repeat.${k}`)}
                  </option>
                ))}
                {repeat === "custom" && <option value="custom">{t("calendar.repeat.custom")}</option>}
              </select>
            </div>
          </div>
          <div className="field">
            <label htmlFor="ev-loc">{t("calendar.editor.location")}</label>
            <input id="ev-loc" className="input" value={location} onChange={(x) => setLocation(x.target.value)} />
          </div>
          <div className="ck-video">
            <i className="ph ph-video-camera" />
            {joinUrl ? (
              <>
                <input className="mk-c-input" value={joinUrl} onChange={(x) => setJoinUrl(x.target.value)} aria-label={t("calendar.editor.videoLink")} />
                <span className="mk-muted">{platform ?? ""}</span>
                <button type="button" className="mk-icon" onClick={() => setJoinUrl("")} aria-label="remove">
                  <i className="ph ph-x" />
                </button>
              </>
            ) : (
              <>
                <button type="button" className="mk-link ck-video-add" onClick={() => setJoinUrl(meetLink())}>
                  {t("calendar.editor.addVideo")}
                </button>
                <span className="mk-muted">{t("calendar.editor.videoHint")}</span>
              </>
            )}
          </div>
          <div className="ck-opts">
            <label>
              <i className="ph ph-bell" />
              <select value={alarm ?? -1} onChange={(x) => setAlarm(Number(x.target.value) < 0 ? null : Number(x.target.value))} aria-label={t("calendar.editor.reminder")}>
                <option value={-1}>{t("calendar.editor.noReminder")}</option>
                {[0, 5, 10, 15, 30, 60, 120, 1440].map((m) => (
                  <option key={m} value={m}>
                    {t("calendar.editor.before", { count: m })}
                  </option>
                ))}
              </select>
            </label>
            <label>
              <i className="ph ph-eye-slash" />
              <select value={show} onChange={(x) => setShow(x.target.value)} aria-label={t("calendar.editor.showAs")}>
                {["BUSY", "TENTATIVE", "FREE", "OOF"].map((s) => (
                  <option key={s} value={s}>
                    {t(`calendar.showAs.${s}`)}
                  </option>
                ))}
              </select>
            </label>
            <label>
              <input type="checkbox" checked={priv} onChange={(x) => setPriv(x.target.checked)} />
              <i className="ph ph-lock" />
              {t("calendar.editor.private")}
            </label>
          </div>
          <textarea className="input ck-desc" placeholder={t("calendar.editor.notes")} value={desc} onChange={(x) => setDesc(x.target.value)} />
          {err && <div className="mk-c-error">{err}</div>}
          <div className="ck-editor-actions">
            {existing && existing.editable && (
              <button
                type="button"
                className="btn btn-ghost mk-danger"
                onClick={async () => {
                  await cal.remove(existing.id, null, true);
                  onSaved(t(existing.event.attendees.length && existing.organizerIsMe ? "calendar.toast.cancelSent" : "calendar.toast.deleted"));
                }}
              >
                <i className="ph ph-trash" />
                {existing.event.attendees.length && existing.organizerIsMe ? t("calendar.editor.cancelMeeting") : t("calendar.editor.delete")}
              </button>
            )}
            <span className="mk-acc-spacer" />
            {sendable ? (
              <>
                <button type="button" className="btn btn-secondary" disabled={busy} onClick={() => void save(false)}>
                  {t("calendar.editor.saveOnly")}
                </button>
                <button type="button" className="btn btn-primary" disabled={busy} onClick={() => void save(true)}>
                  <i className="ph ph-paper-plane-tilt" />
                  {existing ? t("calendar.editor.sendUpdate") : t("calendar.editor.send")}
                </button>
              </>
            ) : (
              <button type="button" className="btn btn-primary" disabled={busy || !writable.length} onClick={() => void save(false)}>
                {t("calendar.editor.save")}
              </button>
            )}
          </div>
        </div>
        <Scheduler
          day={startOfDay(start)}
          rows={rows}
          start={ts(start)}
          end={ts(end)}
          onDay={(d) => {
            setDate(toDateInput(d));
            if (allDay) setEndDate(toDateInput(d));
          }}
          onPick={(s) => {
            const dur = ts(end) - ts(start);
            const ns = fromTs(s);
            setAllDay(false);
            setDate(toDateInput(ns));
            setFrom(toTimeInput(ns));
            setTo(toTimeInput(fromTs(s + Math.max(dur, 900))));
          }}
        />
      </div>
    </div>
  );
}

export { DAY };
