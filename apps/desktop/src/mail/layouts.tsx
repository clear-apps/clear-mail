// Mail layouts 1b (Triaged inbox + docked day) and 1c (Today stream), from designs/Clear Mail.dc.html.
// Triage comes from local rules in the engine (packages/mail/src/triage.rs); no server, no AI.
import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import type { TFunction } from "i18next";
import { mail, type Account, type Address, type MessageDetail, type MessageSummary, type Triaged } from "./api";
import { displayName, fileIcon, initials, listTime } from "./format";
import { cal, type Occurrence } from "../calendar/api";
import { addDays, hm, startOfDay, startOfMonth, ts } from "../calendar/dates";
import { request } from "../shell/intents";

export type Layout = "classic" | "triaged" | "today";
export const LAYOUTS: Layout[] = ["classic", "triaged", "today"];

const BUCKETS: { key: Triaged["bucket"]; icon: string }[] = [
  { key: "reply", icon: "ph-arrow-bend-up-left" },
  { key: "waiting", icon: "ph-hourglass" },
  { key: "fyi", icon: "ph-info" },
];

/** Triaged items in display order (reply → waiting → FYI, newest first inside a group). */
export function triageOrder(items: Triaged[]): Triaged[] {
  return BUCKETS.flatMap((b) => items.filter((i) => i.bucket === b.key));
}

/** The people on a message other than me (for "Find 30 min with…" and the people panel). */
export function participants(d: MessageDetail | null, accounts: Account[]): Address[] {
  if (!d) return [];
  const mine = new Set(accounts.map((a) => a.email.toLowerCase()));
  const seen = new Set<string>();
  return [d.summary.from, ...d.to, ...d.cc].filter((a) => {
    const k = a.email.toLowerCase();
    if (!k || mine.has(k) || seen.has(k)) return false;
    seen.add(k);
    return true;
  });
}

// ── 1b: triaged list (380) ───────────────────────────────────────────────────

export function TriageList({
  items,
  loading,
  focus,
  selected,
  onSelect,
}: {
  items: Triaged[];
  loading: boolean;
  focus: number | null;
  selected: number[];
  onSelect: (id: number, mod: { toggle: boolean; range: boolean }) => void;
}) {
  const { t } = useTranslation();
  const [closed, setClosed] = useState<string[]>([]);
  useEffect(() => {
    document.querySelector('.mk-triage [data-focus="true"]')?.scrollIntoView({ block: "nearest" });
  }, [focus]);
  return (
    <div className="mk-list mk-triage">
      <div className="mk-list-head">
        <span className="mk-tab" aria-selected>
          {t("mail.triage.title")}
        </span>
        <span className="mk-muted mk-triage-span">{t("mail.triage.span")}</span>
      </div>
      <div className="mk-divider" />
      <div className="mk-list-scroll" role="listbox" aria-multiselectable aria-label={t("mail.messages")}>
        {BUCKETS.map((b) => {
          const group = items.filter((i) => i.bucket === b.key);
          const open = !closed.includes(b.key);
          return (
            <section key={b.key} className="mk-tgroup" data-bucket={b.key}>
              <button
                type="button"
                className="mk-tgroup-head"
                aria-expanded={open}
                onClick={() => setClosed((c) => (open ? [...c, b.key] : c.filter((x) => x !== b.key)))}
              >
                <i className={`ph ${b.icon}`} />
                <span>{t(`mail.triage.${b.key}`)}</span>
                <span className="mk-tgroup-count">{group.length}</span>
                <i className={`ph ${open ? "ph-caret-down" : "ph-caret-right"} mk-tgroup-caret`} />
              </button>
              {open &&
                group.map(({ summary: m, why, waitingOn }) => (
                  <div
                    key={m.id}
                    role="option"
                    aria-selected={selected.includes(m.id)}
                    data-focus={m.id === focus}
                    data-unread={!m.seen}
                    className="mk-trow"
                    onClick={(e) => onSelect(m.id, { toggle: e.ctrlKey || e.metaKey, range: e.shiftKey })}
                  >
                    <div className="mk-row-top">
                      <span className="mk-row-from">
                        {waitingOn ? t("mail.triage.to", { name: displayName(waitingOn) }) : displayName(m.from) || t("mail.noSender")}
                      </span>
                      <span className="mk-row-time">{listTime(m.date, t)}</span>
                    </div>
                    <div className="mk-row-subject">
                      {m.hasInvite && <i className="ph ph-calendar-blank" />}
                      <span>{m.subject || t("mail.noSubject")}</span>
                      {m.hasAttachments && <i className="ph ph-paperclip" />}
                    </div>
                    <div className="mk-trow-why">{why}</div>
                  </div>
                ))}
              {open && group.length === 0 && <div className="mk-tgroup-empty">{t(`mail.triage.empty.${b.key}`)}</div>}
            </section>
          );
        })}
        {loading && items.length === 0 && <div className="mk-empty mk-loading">{t("mail.loading")}</div>}
      </div>
    </div>
  );
}

/** Ready-made replies for the suggested-reply card, picked from the triage reason. */
export function suggestions(why: string, t: TFunction): string[] {
  const due = /by (.+)$/.exec(why)?.[1];
  const when = due ?? t("mail.suggest.tomorrow");
  if (why.startsWith("Yes/no")) return [t("mail.suggest.yes"), t("mail.suggest.no")];
  if (why.includes("approve")) return [t("mail.suggest.approved"), t("mail.suggest.later", { when })];
  if (why.includes("review") || why.includes("sign")) return [t("mail.suggest.willReview", { when }), t("mail.suggest.thanks")];
  if (why.startsWith("Meeting")) return [];
  return [t("mail.suggest.later", { when }), t("mail.suggest.thanks")];
}

/** Decision banner + suggested reply card at the top of the reading pane (1b). */
export function DecisionBanner({ item, onReply }: { item: Triaged; onReply: (lead?: string) => void }) {
  const { t } = useTranslation();
  if (item.bucket === "fyi") return null;
  const replies = item.bucket === "reply" ? suggestions(item.why, t) : [];
  return (
    <div className="mk-decision" data-bucket={item.bucket}>
      <div className="mk-decision-head">
        <i className={`ph ${item.bucket === "reply" ? "ph-arrow-bend-up-left" : "ph-hourglass"}`} />
        <div>
          <div className="mk-decision-title">{t(`mail.triage.${item.bucket}`)}</div>
          <div className="mk-muted">{item.why}</div>
        </div>
        {item.bucket === "reply" && (
          <button type="button" className="btn btn-primary" onClick={() => onReply()}>
            {t("mail.actions.reply")}
          </button>
        )}
        {item.bucket === "waiting" && item.waitingOn && (
          <button type="button" className="btn" onClick={() => request({ kind: "compose", to: [item.waitingOn!] })}>
            {t("mail.triage.nudge")}
          </button>
        )}
      </div>
      {replies.length > 0 && (
        <div className="mk-suggest">
          <span className="mk-suggest-label">{t("mail.suggest.title")}</span>
          {replies.map((r) => (
            <button key={r} type="button" className="mk-suggest-chip" onClick={() => onReply(r)}>
              {r}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}

// ── 1b: docked day (290) ─────────────────────────────────────────────────────

const HOUR_PX = 44;
const FIRST_HOUR = 8;
const LAST_HOUR = 19;

function useOccurrences(from: number, to: number): Occurrence[] {
  const [occ, setOcc] = useState<Occurrence[]>([]);
  useEffect(() => {
    let stale = false;
    void cal
      .occurrences(from, to)
      .then((o) => !stale && setOcc(o))
      .catch(() => undefined);
    return () => {
      stale = true;
    };
  }, [from, to]);
  return occ;
}

function useNow(): number {
  const [now, setNow] = useState(() => Date.now() / 1000);
  useEffect(() => {
    const id = window.setInterval(() => setNow(Date.now() / 1000), 60_000);
    return () => window.clearInterval(id);
  }, []);
  return now;
}

export function DayPane({ people, subject }: { people: Address[]; subject: string }) {
  const { t } = useTranslation();
  const now = useNow();
  const [day, setDay] = useState(() => startOfDay(new Date()));
  const month = startOfMonth(day);
  const monthOcc = useOccurrences(ts(month), ts(addDays(month, 42)));
  const dayFrom = ts(day);
  const events = monthOcc.filter((o) => !o.allDay && o.start < dayFrom + 86_400 && o.end > dayFrom).sort((a, b) => a.start - b.start);
  const allDay = monthOcc.filter((o) => o.allDay && o.start < dayFrom + 86_400 && o.end > dayFrom);
  const [slot, setSlot] = useState<number | null | undefined>(undefined);

  // Mini month, Monday first.
  const lead = (month.getDay() + 6) % 7;
  const cells = Array.from({ length: 42 }, (_, i) => addDays(month, i - lead));
  const busyDays = new Set(monthOcc.map((o) => startOfDay(new Date(o.start * 1000)).getTime()));
  const today = startOfDay(new Date()).getTime();

  const nowTop = ((now - dayFrom) / 3600 - FIRST_HOUR) * HOUR_PX;
  const find = async () => {
    setSlot(null);
    const emails = people.map((p) => p.email);
    const found = await cal.suggest(emails, ts(startOfDay(new Date())), 30).catch(() => [] as number[]);
    const next = found.find((s) => s > now) ?? null;
    setSlot(next);
  };
  useEffect(() => setSlot(undefined), [people.map((p) => p.email).join()]); // eslint-disable-line react-hooks/exhaustive-deps

  return (
    <aside className="mk-day" aria-label={t("mail.day.title")}>
      <div className="mk-mini">
        <div className="mk-mini-head">
          <span>{month.toLocaleDateString("en-GB", { month: "long", year: "numeric" })}</span>
          <button type="button" className="mk-icon" title={t("mail.day.prev")} onClick={() => setDay(startOfMonth(addDays(month, -1)))}>
            <i className="ph ph-caret-left" />
          </button>
          <button type="button" className="mk-icon" title={t("mail.day.next")} onClick={() => setDay(startOfMonth(addDays(month, 32)))}>
            <i className="ph ph-caret-right" />
          </button>
        </div>
        <div className="mk-mini-grid">
          {["M", "T", "W", "T", "F", "S", "S"].map((d, i) => (
            <span key={i} className="mk-mini-dow">
              {d}
            </span>
          ))}
          {cells.map((c) => (
            <button
              key={c.getTime()}
              type="button"
              className="mk-mini-day"
              data-out={c.getMonth() !== month.getMonth()}
              data-busy={busyDays.has(c.getTime())}
              data-today={c.getTime() === today}
              aria-pressed={c.getTime() === day.getTime()}
              onClick={() => setDay(c)}
            >
              {c.getDate()}
            </button>
          ))}
        </div>
      </div>
      <div className="mk-divider" />
      <div className="mk-day-title">
        {day.getTime() === today ? t("mail.day.today") : day.toLocaleDateString("en-GB", { weekday: "long", day: "numeric", month: "short" })}
      </div>
      {allDay.map((o) => (
        <div key={`${o.eventId}-${o.start}`} className="mk-day-allday">
          {o.summary}
        </div>
      ))}
      <div className="mk-timeline">
        <div className="mk-timeline-inner" style={{ height: (LAST_HOUR - FIRST_HOUR) * HOUR_PX }}>
          {Array.from({ length: LAST_HOUR - FIRST_HOUR }, (_, i) => (
            <div key={i} className="mk-hour" style={{ top: i * HOUR_PX }}>
              <span>{String(FIRST_HOUR + i).padStart(2, "0")}</span>
            </div>
          ))}
          {events.map((o) => {
            const top = Math.max(0, ((o.start - dayFrom) / 3600 - FIRST_HOUR) * HOUR_PX) + 1;
            const h = Math.max(18, ((o.end - o.start) / 3600) * HOUR_PX - 3);
            const on = o.start <= now && o.end > now;
            return (
              <div key={`${o.eventId}-${o.start}`} className="mk-tl-event" data-on={on} data-short={h < 36} style={{ top, height: h }} title={[o.summary, o.location].filter(Boolean).join(" · ")}>
                <span className="mk-tl-title">{o.summary}</span>
                <span className="mk-tl-time">
                  {hm(o.start)}–{hm(o.end)}
                </span>
              </div>
            );
          })}
          {day.getTime() === today && nowTop >= 0 && nowTop <= (LAST_HOUR - FIRST_HOUR) * HOUR_PX && <div className="mk-now" style={{ top: nowTop }} />}
        </div>
      </div>
      {people.length > 0 && (
        <div className="mk-find">
          {slot === undefined || slot === null ? (
            <button type="button" className="btn mk-find-btn" disabled={slot === null} onClick={() => void find()}>
              <i className="ph ph-magnifying-glass" />
              <span>{t("mail.day.find", { names: people.slice(0, 2).map((p) => displayName(p).split(" ")[0]).join(" & ") + (people.length > 2 ? ` +${people.length - 2}` : "") })}</span>
            </button>
          ) : (
            <div className="mk-find-slot">
              <span>{t("mail.day.free", { when: new Date(slot * 1000).toLocaleString("en-GB", { weekday: "short", hour: "2-digit", minute: "2-digit" }) })}</span>
              <button type="button" className="btn btn-primary" onClick={() => request({ kind: "meet", attendees: people, title: subject, start: slot, minutes: 30 })}>
                {t("mail.day.invite")}
              </button>
            </div>
          )}
        </div>
      )}
    </aside>
  );
}

// ── 1c: today stream (340) ───────────────────────────────────────────────────

type StreamItem =
  | { kind: "mail"; at: number; m: MessageSummary }
  | { kind: "event"; at: number; o: Occurrence }
  | { kind: "now"; at: number }
  | { kind: "earlier"; at: number }
  | { kind: "bundle"; at: number; list: MessageSummary[] };

export function TodayStream({
  messages,
  focus,
  selected,
  loading,
  onSelect,
}: {
  messages: MessageSummary[];
  focus: number | null;
  selected: number[];
  loading: boolean;
  onSelect: (id: number, mod: { toggle: boolean; range: boolean }) => void;
}) {
  const { t } = useTranslation();
  const now = useNow();
  const start = ts(startOfDay(new Date()));
  const occ = useOccurrences(start, start + 86_400);
  const [bundleOpen, setBundleOpen] = useState(false);
  const items = useMemo<StreamItem[]>(() => {
    const earlier = messages.filter((m) => m.date < start);
    const people = messages.filter((m) => !m.isBulk && m.date >= start);
    const bulk = messages.filter((m) => m.isBulk && m.date >= start);
    const list: StreamItem[] = [
      ...people.map((m) => ({ kind: "mail" as const, at: m.date, m })),
      ...occ.filter((o) => !o.allDay).map((o) => ({ kind: "event" as const, at: o.start, o })),
      { kind: "now", at: now },
    ];
    list.sort((a, b) => a.at - b.at);
    if (bulk.length) list.push({ kind: "bundle", at: Infinity, list: bulk });
    if (!earlier.length) return list;
    return [{ kind: "earlier", at: 0 }, ...earlier.map((m) => ({ kind: "mail" as const, at: m.date, m })), ...list];
  }, [messages, occ, now, start]);

  const row = (m: MessageSummary, time: string) => (
    <div
      key={m.id}
      role="option"
      className="mk-srow"
      aria-selected={selected.includes(m.id)}
      data-focus={m.id === focus}
      data-unread={!m.seen}
      onClick={(e) => onSelect(m.id, { toggle: e.ctrlKey || e.metaKey, range: e.shiftKey })}
    >
      <span className="mk-stime">{time}</span>
      <i className="ph ph-envelope-simple mk-sicon" />
      <div className="mk-smain">
        <div className="mk-stitle">{m.subject || t("mail.noSubject")}</div>
        <div className="mk-ssub">
          {displayName(m.from)}
          {m.preview ? ` · ${m.preview}` : ""}
        </div>
      </div>
    </div>
  );

  return (
    <div className="mk-list mk-stream">
      <div className="mk-list-head">
        <span className="mk-tab" aria-selected>
          {t("mail.today.title")}
        </span>
        <span className="mk-muted mk-triage-span">{new Date().toLocaleDateString("en-GB", { weekday: "long", day: "numeric", month: "long" })}</span>
      </div>
      <div className="mk-divider" />
      <div className="mk-list-scroll" role="listbox" aria-label={t("mail.today.title")}>
        {items.map((it) => {
          if (it.kind === "now")
            return (
              <div key="now" className="mk-snow">
                <span>{t("mail.today.now")}</span>
              </div>
            );
          if (it.kind === "earlier")
            return (
              <div key="earlier" className="mk-searlier">
                {t("mail.today.earlier")}
              </div>
            );
          if (it.kind === "mail") return row(it.m, it.m.date < start ? listTime(it.m.date, t) : hm(it.m.date));
          if (it.kind === "event") {
            const o = it.o;
            const past = o.end <= now;
            const soon = o.start > now && o.start - now < 3600;
            return (
              <div key={`e${o.eventId}-${o.start}`} className="mk-srow mk-sevent" data-past={past}>
                <span className="mk-stime">{hm(o.start)}</span>
                <i className="ph ph-calendar-blank mk-sicon" />
                <div className="mk-smain">
                  <div className="mk-stitle">{o.summary}</div>
                  <div className="mk-ssub">
                    {soon ? t("mail.today.inMin", { n: Math.round((o.start - now) / 60) }) : `${hm(o.start)}–${hm(o.end)}`}
                    {o.location ? ` · ${o.location}` : ""}
                  </div>
                </div>
              </div>
            );
          }
          return (
            <div key="bundle">
              <button type="button" className="mk-srow mk-sbundle" aria-expanded={bundleOpen} onClick={() => setBundleOpen((v) => !v)}>
                <span className="mk-stime">{t("mail.today.later")}</span>
                <i className="ph ph-stack mk-sicon" />
                <div className="mk-smain">
                  <div className="mk-stitle">{t("mail.today.bundle", { count: it.list.length })}</div>
                  <div className="mk-ssub">{t("mail.today.bundleSub")}</div>
                </div>
              </button>
              {bundleOpen && it.list.map((m) => row(m, ""))}
            </div>
          );
        })}
        {!loading && messages.every((m) => m.date < start) && occ.length === 0 && (
          <div className="mk-empty">
            <i className="ph ph-sun-horizon" />
            {t("mail.today.empty")}
          </div>
        )}
      </div>
    </div>
  );
}

// ── 1c: people context (270) ─────────────────────────────────────────────────

export function PeoplePanel({ detail, accounts }: { detail: MessageDetail | null; accounts: Account[] }) {
  const { t } = useTranslation();
  const person = detail ? (participants(detail, accounts)[0] ?? detail.summary.from) : null;
  const [recent, setRecent] = useState<MessageSummary[]>([]);
  const [files, setFiles] = useState<{ id: number; index: number; name: string; date: number }[]>([]);
  useEffect(() => {
    setRecent([]);
    setFiles([]);
    if (!person?.email) return;
    let stale = false;
    void mail
      .search(person.email)
      .then(async (list) => {
        if (stale) return;
        setRecent(list.slice(0, 5));
        const withFiles = list.filter((m) => m.hasAttachments).slice(0, 3);
        const details = await Promise.all(withFiles.map((m) => mail.message(m.id).catch(() => null)));
        if (stale) return;
        setFiles(details.flatMap((d) => (d ? d.attachments.map((a) => ({ id: d.summary.id, index: a.index, name: a.name, date: d.summary.date })) : [])).slice(0, 5));
      })
      .catch(() => undefined);
    return () => {
      stale = true;
    };
  }, [person?.email]);

  if (!person) return <aside className="mk-people mk-people-empty">{t("mail.people.empty")}</aside>;
  const others = detail ? participants(detail, accounts).slice(1) : [];
  return (
    <aside className="mk-people" aria-label={t("mail.people.title")}>
      <div className="mk-people-card">
        <div className="mk-avatar mk-avatar-lg">{initials(person)}</div>
        <div className="mk-people-name">{displayName(person)}</div>
        <div className="mk-muted mk-people-mail">{person.email}</div>
        <div className="mk-people-actions">
          <button type="button" className="btn" onClick={() => request({ kind: "compose", to: [person] })}>
            <i className="ph ph-envelope-simple" /> {t("mail.people.email")}
          </button>
          <button type="button" className="btn" onClick={() => request({ kind: "meet", attendees: [person, ...others], title: detail?.summary.subject })}>
            <i className="ph ph-calendar-plus" /> {t("mail.people.meet")}
          </button>
        </div>
      </div>
      {others.length > 0 && (
        <>
          <div className="mk-section">{t("mail.people.alsoHere")}</div>
          <div className="mk-people-also">
            {others.slice(0, 6).map((p) => (
              <span key={p.email} className="mk-avatar mk-avatar-sm" title={`${displayName(p)} <${p.email}>`}>
                {initials(p)}
              </span>
            ))}
          </div>
        </>
      )}
      <div className="mk-section">{t("mail.people.recent")}</div>
      {recent.map((m) => (
        <div key={m.id} className="mk-people-item">
          <span className="mk-people-item-title">{m.subject || t("mail.noSubject")}</span>
          <span className="mk-muted">{listTime(m.date, t)}</span>
        </div>
      ))}
      {recent.length === 0 && <div className="mk-muted mk-people-none">{t("mail.people.none")}</div>}
      <div className="mk-section">{t("mail.people.files")}</div>
      {files.map((f) => (
        <button key={`${f.id}-${f.index}`} type="button" className="mk-people-item mk-people-file" onClick={() => void mail.openAttachment(f.id, f.index).catch(() => undefined)}>
          <i className={`ph ${fileIcon(f.name)}`} />
          <span className="mk-people-item-title">{f.name}</span>
          <span className="mk-muted">{listTime(f.date, t)}</span>
        </button>
      ))}
      {files.length === 0 && <div className="mk-muted mk-people-none">{t("mail.people.noFiles")}</div>}
    </aside>
  );
}
