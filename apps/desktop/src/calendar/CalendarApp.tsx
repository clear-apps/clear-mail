import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { openUrl } from "@tauri-apps/plugin-opener";
import { live, mail, type Account } from "../mail/api";
import { cal, onCalendarChanged, PLATFORMS, type CalendarInfo, type EventDetail, type Occurrence } from "./api";
import { addDays, allDayDate, fromTs, hm, rangeFor, rangeTitle, startOfDay, step, timeRange, ts, type View } from "./dates";
import { Agenda, MiniMonth, MonthGrid, TimeGrid } from "./Views";
import { PollEditor, PollsPanel } from "./polls";
import { EventEditor, type EditorSeed } from "./EventEditor";
import { onIntent, take } from "../shell/intents";
import "./calendar.css";

const PERM: Record<string, string> = { owner: "", edit: "Can edit", read: "Can view", freebusy: "Free/busy" };
const HUES = [289, 190, 60, 145, 20, 330];

export function openJoin(url: string) {
  if (live) void openUrl(url);
  else window.open(url, "_blank", "noopener");
}

/** Event details popover (click an event). */
function EventPopover({
  detail,
  occ,
  anchor,
  onEdit,
  onClose,
  onDelete,
}: {
  detail: EventDetail;
  occ: Occurrence;
  anchor: DOMRect;
  onEdit: () => void;
  onClose: () => void;
  onDelete: (series: boolean) => void;
}) {
  const { t } = useTranslation();
  const e = detail.event;
  const left = Math.min(anchor.right + 8, window.innerWidth - 380);
  const top = Math.max(60, Math.min(anchor.top, window.innerHeight - 380));
  const p = occ.platform ? PLATFORMS[occ.platform] : null;
  const counts = e.attendees.reduce<Record<string, number>>((m, a) => ((m[a.partstat] = (m[a.partstat] ?? 0) + 1), m), {});
  return (
    <div className="ck-pop-backdrop" onMouseDown={onClose}>
      <div className="ck-pop" style={{ left, top }} onMouseDown={(x) => x.stopPropagation()} role="dialog">
        <div className="ck-pop-head">
          <span className="ck-pop-dot" style={{ background: occ.color }} />
          <span className="ck-pop-title">{e.summary || t("calendar.editor.untitled")}</span>
          {detail.editable && (
            <button type="button" className="mk-icon" title={t("calendar.edit")} onClick={onEdit}>
              <i className="ph ph-pencil-simple" />
            </button>
          )}
          <button type="button" className="mk-icon" onClick={onClose} aria-label={t("common.close")}>
            <i className="ph ph-x" />
          </button>
        </div>
        <div className="ck-pop-line">
          <i className="ph ph-clock" />
          {occ.allDay
            ? `${allDayDate(occ.start).toLocaleDateString("en-GB", { weekday: "short", day: "numeric", month: "short" })} · ${t("calendar.allDay")}`
            : `${fromTs(occ.start).toLocaleDateString("en-GB", { weekday: "short", day: "numeric", month: "short" })} · ${timeRange(occ.start, occ.end, false)}`}
          {e.rrule && <span className="tag tag-neutral">{t("calendar.recurring")}</span>}
        </div>
        {e.location && (
          <div className="ck-pop-line">
            <i className="ph ph-map-pin" />
            {e.location}
          </div>
        )}
        <div className="ck-pop-line">
          <i className="ph ph-calendar-blank" />
          {detail.calendar.name}
          {e.organizer && !detail.organizerIsMe && <span className="mk-muted"> · {t("calendar.organizer", { name: e.organizer.name || e.organizer.email })}</span>}
        </div>
        {e.attendees.length > 0 && (
          <div className="ck-pop-line">
            <i className="ph ph-users" />
            {t("calendar.attendeesSummary", { n: e.attendees.length, yes: counts.ACCEPTED ?? 0, maybe: counts.TENTATIVE ?? 0, no: counts.DECLINED ?? 0 })}
          </div>
        )}
        {occ.joinUrl && (
          <div className="ck-join">
            <span className="mk-mono">{p?.[0] ?? "V"}</span>
            <div className="ck-join-text">
              <div>{t("calendar.onlineMeeting", { platform: p?.[1] ?? t("calendar.video") })}</div>
              <div className="mk-muted">{t("calendar.joinHint")}</div>
            </div>
            <button type="button" className="btn btn-primary" onClick={() => openJoin(occ.joinUrl!)}>
              <i className="ph ph-video-camera" />
              {t("calendar.join")}
            </button>
          </div>
        )}
        {e.description && <div className="ck-pop-desc">{e.description}</div>}
        {detail.editable && (
          <div className="ck-pop-actions">
            {e.rrule ? (
              <>
                <button type="button" className="btn btn-ghost mk-danger" onClick={() => onDelete(false)}>
                  {t("calendar.deleteOccurrence")}
                </button>
                <button type="button" className="btn btn-ghost mk-danger" onClick={() => onDelete(true)}>
                  {t("calendar.deleteSeries")}
                </button>
              </>
            ) : (
              <button type="button" className="btn btn-ghost mk-danger" onClick={() => onDelete(true)}>
                <i className="ph ph-trash" />
                {e.attendees.length && detail.organizerIsMe ? t("calendar.editor.cancelMeeting") : t("calendar.editor.delete")}
              </button>
            )}
          </div>
        )}
      </div>
    </div>
  );
}

/** Add a calendar: ICS / webcal subscription (a colleague's published calendar, holidays, a room). */
function AddCalendar({ onClose, onDone }: { onClose: () => void; onDone: (msg: string) => void }) {
  const { t } = useTranslation();
  const [url, setUrl] = useState("");
  const [name, setName] = useState("");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  return (
    <div className="dialog-backdrop mk-setup-backdrop" onMouseDown={(x) => x.target === x.currentTarget && onClose()}>
      <div className="dialog">
        <div className="dialog-title">{t("calendar.add.title")}</div>
        <div className="dialog-body mk-help">{t("calendar.add.intro")}</div>
        <div className="field">
          <label htmlFor="ac-url">{t("calendar.add.url")}</label>
          <input id="ac-url" className="input" placeholder="https://… or webcal://…" value={url} onChange={(e) => setUrl(e.target.value)} />
        </div>
        <div className="field">
          <label htmlFor="ac-name">{t("calendar.add.name")}</label>
          <input id="ac-name" className="input" placeholder={t("calendar.add.namePh")} value={name} onChange={(e) => setName(e.target.value)} />
        </div>
        {err && <div className="mk-c-error">{err}</div>}
        <div className="dialog-actions">
          <button type="button" className="btn btn-secondary" onClick={onClose}>
            {t("common.cancel")}
          </button>
          <button
            type="button"
            className="btn btn-primary"
            disabled={busy || !/^(https?|webcal):\/\//i.test(url.trim())}
            onClick={async () => {
              setBusy(true);
              try {
                await cal.addSubscription(url.trim(), name.trim() || url.trim().split("/").pop() || "Calendar");
                onDone(t("calendar.add.done"));
              } catch (e) {
                setErr(String(e));
              } finally {
                setBusy(false);
              }
            }}
          >
            {t("calendar.add.subscribe")}
          </button>
        </div>
      </div>
    </div>
  );
}

/** Clear Calendar (design 5a). */
export function CalendarApp() {
  const { t } = useTranslation();
  const [view, setView] = useState<View>(() => {
    try {
      return (localStorage.getItem("clear.calendar.view") as View) || "week";
    } catch {
      return "week";
    }
  });
  const [anchor, setAnchor] = useState(() => (live ? new Date() : new Date(2026, 10, 13)));
  const [calendars, setCalendars] = useState<CalendarInfo[]>([]);
  const [items, setItems] = useState<Occurrence[]>([]);
  const [accounts, setAccounts] = useState<Account[]>([]);
  const [pop, setPop] = useState<{ occ: Occurrence; detail: EventDetail; rect: DOMRect } | null>(null);
  const [pollOpen, setPollOpen] = useState(false);
  const [pollKey, setPollKey] = useState(0);
  const [editor, setEditor] = useState<{ seed: EditorSeed | null; existing: EventDetail | null } | null>(null);
  const [adding, setAdding] = useState(false);
  const [toast, setToast] = useState<string | null>(null);
  const [colorMenu, setColorMenu] = useState<number | null>(null);
  const toastTimer = useRef<number | undefined>(undefined);

  const range = useMemo(() => rangeFor(view, anchor), [view, anchor]);
  const load = useCallback(async () => {
    const [c, o] = await Promise.all([cal.calendars(), cal.occurrences(ts(range.from) - 86_400, ts(range.to) + 86_400)]);
    setCalendars(c);
    setItems(o);
  }, [range]);

  useEffect(() => void load(), [load]);
  useEffect(() => onCalendarChanged(() => void load()), [load]);
  useEffect(() => void mail.accounts().then(setAccounts), []);
  // "Meet" from Contacts: new meeting with that person, next full hour.
  useEffect(() => {
    const handle = () => {
      const m = take("meet");
      if (!m) return;
      const s = new Date();
      if (m.start) s.setTime(m.start * 1000);
      else s.setHours(s.getHours() + 1, 0, 0, 0);
      setEditor({ seed: { start: s, end: new Date(s.getTime() + (m.minutes ?? 30) * 60_000), allDay: false, attendees: m.attendees, summary: m.title }, existing: null });
    };
    handle();
    return onIntent(handle);
  }, []);
  useEffect(() => {
    try {
      localStorage.setItem("clear.calendar.view", view);
    } catch {
      /* per-device convenience only */
    }
  }, [view]);

  const say = (m: string) => {
    setToast(m);
    window.clearTimeout(toastTimer.current);
    toastTimer.current = window.setTimeout(() => setToast(null), 3500);
  };

  // Keyboard: Ctrl+N new event, T today, ←/→ previous/next, 1–5 views (like Outlook's Ctrl+Alt+1–5).
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const el = e.target as HTMLElement;
      if (el.isContentEditable || ["INPUT", "TEXTAREA", "SELECT"].includes(el.tagName) || editor || adding) return;
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "n") {
        e.preventDefault();
        const s = new Date();
        s.setMinutes(s.getMinutes() < 30 ? 30 : 60, 0, 0);
        return setEditor({ seed: { start: s, end: new Date(s.getTime() + 1800_000), allDay: false }, existing: null });
      }
      if (e.key === "t") return setAnchor(new Date());
      if (e.key === "ArrowLeft") return setAnchor((a) => step(view, a, -1));
      if (e.key === "ArrowRight") return setAnchor((a) => step(view, a, 1));
      const v = (["day", "workweek", "week", "month", "agenda"] as View[])[Number(e.key) - 1];
      if (v && (e.ctrlKey || e.altKey)) return setView(v);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [view, editor, adding]);

  const open = async (occ: Occurrence, el: HTMLElement) => {
    try {
      const detail = await cal.event(occ.eventId);
      setPop({ occ, detail, rect: el.getBoundingClientRect() });
    } catch (e) {
      say(String(e));
    }
  };

  const busyDays = useMemo(() => new Set(items.map((o) => (o.allDay ? allDayDate(o.start) : startOfDay(fromTs(o.start))).toDateString())), [items]);
  const own = calendars.filter((c) => !c.shared);
  const shared = calendars.filter((c) => c.shared);
  const me = accounts[0]?.email ?? "";

  const calRow = (c: CalendarInfo) => (
    <div key={c.id} className="ck-cal-row">
      <button
        type="button"
        className="ck-cal-box"
        role="checkbox"
        aria-checked={c.visible}
        aria-label={c.name}
        style={{ background: c.visible ? `color-mix(in srgb, ${c.color} 22%, transparent)` : "transparent", borderColor: c.color }}
        onClick={() => void cal.updateCalendar(c.id, { visible: !c.visible }).then(load)}
      >
        {c.visible && <i className="ph ph-check" style={{ color: c.color }} />}
      </button>
      <span className="ck-cal-name" title={c.owner ? `${c.name} · ${c.owner}` : c.name}>
        {c.name}
      </span>
      <span className="ck-cal-perm">{c.kind === "subscription" ? t("calendar.perm.subscribed") : PERM[c.permission] ? t(`calendar.perm.${c.permission}`) : ""}</span>
      <span className="mk-filter-wrap">
        <button type="button" className="mk-icon ck-cal-more" onClick={() => setColorMenu(colorMenu === c.id ? null : c.id)} aria-label={t("calendar.options")}>
          <i className="ph ph-dots-three" />
        </button>
        {colorMenu === c.id && (
          <div className="mk-menu ck-color-menu" onMouseLeave={() => setColorMenu(null)}>
            <div className="ck-swatches">
              {HUES.map((h) => (
                <button
                  key={h}
                  type="button"
                  className="ck-swatch"
                  style={{ background: `oklch(0.72 0.11 ${h})` }}
                  aria-label={`hue ${h}`}
                  onClick={() => void cal.updateCalendar(c.id, { color: `oklch(0.72 0.11 ${h})` }).then(() => (setColorMenu(null), load()))}
                />
              ))}
            </div>
            {c.kind !== "local" && (
              <button type="button" onClick={() => void cal.removeCalendar(c.id).then(() => (setColorMenu(null), load()))}>
                <i className="ph ph-trash" />
                {t("calendar.removeCalendar")}
              </button>
            )}
          </div>
        )}
      </span>
    </div>
  );

  return (
    <div className="ck-app">
      <div className="ck-toolbar">
        <button
          type="button"
          className="btn btn-primary"
          onClick={() => {
            const s = new Date(anchor);
            s.setHours(new Date().getHours() + 1, 0, 0, 0);
            setEditor({ seed: { start: s, end: new Date(s.getTime() + 1800_000), allDay: false }, existing: null });
          }}
        >
          <i className="ph ph-plus" />
          {t("calendar.newEvent")}
        </button>
        <button type="button" className="btn btn-secondary" title={t("polls.newTip")} onClick={() => setPollOpen(true)}>
          <i className="ph ph-list-checks" />
          {t("polls.new")}
        </button>
        <button type="button" className="btn btn-secondary" onClick={() => setAnchor(new Date())}>
          {t("calendar.today")}
        </button>
        <span className="ck-nav">
          <button type="button" className="mk-icon" aria-label={t("calendar.previous")} onClick={() => setAnchor((a) => step(view, a, -1))}>
            <i className="ph ph-caret-left" />
          </button>
          <button type="button" className="mk-icon" aria-label={t("calendar.next")} onClick={() => setAnchor((a) => step(view, a, 1))}>
            <i className="ph ph-caret-right" />
          </button>
        </span>
        <span className="ck-range">{rangeTitle(view, anchor)}</span>
        <div className="seg ck-views" role="radiogroup">
          {(["day", "workweek", "week", "month", "agenda"] as View[]).map((v) => (
            <label key={v} className="seg-opt">
              <input type="radio" name="ck-view" checked={view === v} onChange={() => setView(v)} />
              {t(`calendar.views.${v}`)}
            </label>
          ))}
        </div>
        <span className="ck-tools">
          <button type="button" className="mk-icon" title={t("calendar.sync")} onClick={() => void cal.sync().then(load)}>
            <i className="ph ph-arrows-clockwise" />
          </button>
          <button type="button" className="mk-icon" title={t("calendar.print")} onClick={() => window.print()}>
            <i className="ph ph-printer" />
          </button>
        </span>
      </div>
      <div className="ck-main">
        <aside className="ck-side">
          <MiniMonth anchor={anchor} busyDays={busyDays} onPick={(d) => setAnchor(d)} />
          <div className="ck-group">
            <div className="ck-group-head">
              {t("calendar.mine")}
              <button type="button" className="mk-icon" title={t("calendar.add.title")} onClick={() => setAdding(true)}>
                <i className="ph ph-plus" />
              </button>
            </div>
            {own.map(calRow)}
          </div>
          {shared.length > 0 && (
            <div className="ck-group">
              <div className="ck-group-head">{t("calendar.sharedWithMe")}</div>
              {shared.map(calRow)}
            </div>
          )}
          <PollsPanel reloadKey={pollKey} onScheduled={() => void load()} />
          <button type="button" className="mk-link ck-open-colleague" onClick={() => setAdding(true)}>
            <i className="ph ph-magnifying-glass" />
            {t("calendar.openColleague")}
          </button>
        </aside>
        <section className="ck-view">
          {(view === "day" || view === "workweek" || view === "week") && (
            <TimeGrid days={range.days} items={items} onOpen={(o, el) => void open(o, el)} onCreate={(s, e, a) => setEditor({ seed: { start: s, end: e, allDay: a }, existing: null })} />
          )}
          {view === "month" && (
            <MonthGrid
              anchor={anchor}
              days={range.days}
              items={items}
              onOpen={(o, el) => void open(o, el)}
              onCreate={(s, e, a) => setEditor({ seed: { start: s, end: e, allDay: a }, existing: null })}
              onDay={(d) => {
                setAnchor(d);
                setView("day");
              }}
            />
          )}
          {view === "agenda" && <Agenda days={range.days} items={items} onOpen={(o, el) => void open(o, el)} />}
        </section>
      </div>

      {pollOpen && (
        <PollEditor
          onClose={() => setPollOpen(false)}
          onSent={(p) => {
            setPollOpen(false);
            setPollKey((k) => k + 1);
            say(t("polls.sent", { title: p.title }));
            void load();
          }}
        />
      )}
      {pop && (
        <EventPopover
          detail={pop.detail}
          occ={pop.occ}
          anchor={pop.rect}
          onClose={() => setPop(null)}
          onEdit={() => {
            setEditor({ seed: null, existing: pop.detail });
            setPop(null);
          }}
          onDelete={async (series) => {
            const d = pop.detail;
            setPop(null);
            await cal.remove(d.id, series ? null : pop.occ.start, true);
            say(t(d.event.attendees.length && d.organizerIsMe ? "calendar.toast.cancelSent" : "calendar.toast.deleted"));
            void load();
          }}
        />
      )}
      {editor && (
        <EventEditor
          calendars={calendars}
          seed={editor.seed}
          existing={editor.existing}
          meEmail={me}
          onClose={() => setEditor(null)}
          onSaved={(m) => {
            setEditor(null);
            say(m);
            void load();
          }}
        />
      )}
      {adding && (
        <AddCalendar
          onClose={() => setAdding(false)}
          onDone={(m) => {
            setAdding(false);
            say(m);
            void load();
          }}
        />
      )}
      {toast && (
        <div className="mk-toast" role="status">
          {toast}
        </div>
      )}
      {!live && <div className="mk-demo-badge">{t("mail.demo")}</div>}
    </div>
  );
}

export { addDays, hm };
