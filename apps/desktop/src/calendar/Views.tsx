import { useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { Occurrence } from "./api";
import { DAY, addDays, allDayDate, fromTs, hm, layoutDay, sameDay, startOfDay, ts } from "./dates";

export const HOUR = 52; // px per hour (design 5a)

const fill = (c: string) => `color-mix(in srgb, ${c} 22%, transparent)`;

function EventChip({ o, onOpen, short }: { o: Occurrence; onOpen: (o: Occurrence, el: HTMLElement) => void; short?: boolean }) {
  const tentative = o.myStatus === "TENTATIVE" || o.myStatus === "NEEDS-ACTION" || o.busyStatus === "TENTATIVE";
  return (
    <button
      type="button"
      className="ck-chip"
      data-cancelled={o.status === "CANCELLED"}
      data-tentative={tentative}
      data-free={o.transp === "TRANSPARENT" || o.busyStatus === "FREE"}
      data-short={short}
      style={{ background: fill(o.color), boxShadow: `inset 2px 0 0 ${o.color}` }}
      onClick={(e) => {
        e.stopPropagation();
        onOpen(o, e.currentTarget);
      }}
    >
      <span className="ck-chip-title">
        {o.private && <i className="ph ph-lock-simple" />}
        {o.recurring && <i className="ph ph-arrows-clockwise" />}
        {o.summary || "(no title)"}
      </span>
      {!o.allDay && <span className="ck-chip-sub">{o.location || `${hm(o.start)}–${hm(o.end)}`}</span>}
      {o.joinUrl && <i className="ph ph-video-camera ck-chip-video" />}
    </button>
  );
}

/** Day / Work week / Week: all-day row + time grid, weekend columns at 0.55 width, "now" line with glow. */
export function TimeGrid({
  days,
  items,
  onOpen,
  onCreate,
}: {
  days: Date[];
  items: Occurrence[];
  onOpen: (o: Occurrence, el: HTMLElement) => void;
  onCreate: (start: Date, end: Date, allDay: boolean) => void;
}) {
  const { t } = useTranslation();
  const scroller = useRef<HTMLDivElement>(null);
  const [now, setNow] = useState(new Date());
  const [drag, setDrag] = useState<{ day: number; a: number; b: number } | null>(null);

  useEffect(() => {
    const id = window.setInterval(() => setNow(new Date()), 60_000);
    return () => window.clearInterval(id);
  }, []);
  useEffect(() => {
    if (scroller.current) scroller.current.scrollTop = HOUR * 7.5;
  }, [days.length]);

  const weekend = (d: Date) => d.getDay() === 0 || d.getDay() === 6;
  const cols = days.map((d) => (days.length > 1 && weekend(d) ? "minmax(0,.55fr)" : "minmax(0,1fr)")).join(" ");
  const grid = { gridTemplateColumns: `52px ${cols}` };

  const timed = useMemo(
    () =>
      days.map((d) => {
        const from = ts(startOfDay(d));
        const to = from + DAY;
        // Clip multi-day events to this day.
        const list = items.filter((o) => !o.allDay && o.start < to && o.end > from).map((o) => ({ ...o, start: Math.max(o.start, from), end: Math.min(Math.max(o.end, o.start + 900), to) }));
        return layoutDay(list);
      }),
    [days, items],
  );
  const allDay = days.map((d) => items.filter((o) => o.allDay && allDayDate(o.start) <= d && d < allDayDate(o.end - 1 > o.start ? o.end : o.start + DAY)));
  const quarter = (y: number) => Math.max(0, Math.min(96, Math.round(y / (HOUR / 4))));

  return (
    <div className="ck-grid-wrap">
      <div className="ck-head" style={grid}>
        <span />
        {days.map((d, i) => (
          <div key={i} className="ck-head-day" data-today={sameDay(d, now)}>
            <div className="ck-head-top">
              <span className="ck-dow">{d.toLocaleDateString("en-GB", { weekday: "short" })}</span>
              <span className="ck-num">{d.getDate()}</span>
            </div>
            <div className="ck-allday" onDoubleClick={() => onCreate(d, addDays(d, 1), true)}>
              {allDay[i].map((o) => (
                <EventChip key={`${o.eventId}-${o.start}`} o={o} onOpen={onOpen} />
              ))}
            </div>
          </div>
        ))}
      </div>
      <div className="ck-body" ref={scroller}>
        <div className="ck-body-grid" style={grid}>
          <div className="ck-hours">
            {Array.from({ length: 24 }, (_, h) => (
              <div key={h} className="ck-hour" style={{ height: HOUR }}>
                {h > 0 ? `${String(h).padStart(2, "0")}:00` : ""}
              </div>
            ))}
          </div>
          {days.map((d, i) => (
            <div
              key={i}
              className="ck-col"
              data-weekend={weekend(d)}
              style={{ height: HOUR * 24 }}
              onMouseDown={(e) => {
                if (e.button !== 0 || (e.target as HTMLElement).closest(".ck-chip")) return;
                const y = e.clientY - e.currentTarget.getBoundingClientRect().top;
                setDrag({ day: i, a: quarter(y), b: quarter(y) + 2 });
              }}
              onMouseMove={(e) => {
                if (!drag || drag.day !== i) return;
                const y = e.clientY - e.currentTarget.getBoundingClientRect().top;
                setDrag({ ...drag, b: Math.max(drag.a + 1, quarter(y) + 1) });
              }}
              onMouseUp={() => {
                if (!drag || drag.day !== i) return;
                const base = startOfDay(d).getTime();
                onCreate(new Date(base + drag.a * 15 * 60_000), new Date(base + drag.b * 15 * 60_000), false);
                setDrag(null);
              }}
              onMouseLeave={() => setDrag(null)}
            >
              {timed[i].map((o) => {
                const top = ((o.start - ts(startOfDay(d))) / 3600) * HOUR;
                const h = Math.max(18, ((o.end - o.start) / 3600) * HOUR - 3);
                return (
                  <div
                    key={`${o.eventId}-${o.start}`}
                    className="ck-slot"
                    style={{ top: top + 1, height: h, left: `calc(${(o.col / o.cols) * 100}% + 3px)`, width: `calc(${100 / o.cols}% - 6px)` }}
                  >
                    <EventChip o={o} onOpen={onOpen} short={o.end - o.start < 40 * 60} />
                  </div>
                );
              })}
              {drag?.day === i && (
                <div className="ck-drag" style={{ top: drag.a * (HOUR / 4), height: (drag.b - drag.a) * (HOUR / 4) }}>
                  {t("calendar.newEvent")}
                </div>
              )}
              {sameDay(d, now) && <div className="ck-now" style={{ top: ((now.getHours() * 60 + now.getMinutes()) / 60) * HOUR }} />}
            </div>
          ))}
        </div>
      </div>
    </div>
  );
}

/** Month: 6×7 grid, up to 3 events per day, "+N more" opens the day. */
export function MonthGrid({
  anchor,
  days,
  items,
  onOpen,
  onCreate,
  onDay,
}: {
  anchor: Date;
  days: Date[];
  items: Occurrence[];
  onOpen: (o: Occurrence, el: HTMLElement) => void;
  onCreate: (start: Date, end: Date, allDay: boolean) => void;
  onDay: (d: Date) => void;
}) {
  const { t } = useTranslation();
  const today = new Date();
  return (
    <div className="ck-month">
      {["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"].map((d) => (
        <div key={d} className="ck-month-dow">
          {d}
        </div>
      ))}
      {days.map((d, i) => {
        const from = ts(d);
        const to = from + DAY;
        const list = items.filter((o) => (o.allDay ? allDayDate(o.start) <= d && d < allDayDate(Math.max(o.end, o.start + DAY)) : o.start < to && o.end > from));
        return (
          <div key={i} className="ck-month-cell" data-out={d.getMonth() !== anchor.getMonth()} onDoubleClick={() => onCreate(new Date(d.getTime() + 9 * 3600_000), new Date(d.getTime() + 10 * 3600_000), false)}>
            <button type="button" className="ck-month-num" data-today={sameDay(d, today)} onClick={() => onDay(d)}>
              {d.getDate()}
            </button>
            {list.slice(0, 3).map((o) => (
              <EventChip key={`${o.eventId}-${o.start}`} o={o} onOpen={onOpen} />
            ))}
            {list.length > 3 && (
              <button type="button" className="mk-link ck-more" onClick={() => onDay(d)}>
                {t("calendar.more", { n: list.length - 3 })}
              </button>
            )}
          </div>
        );
      })}
    </div>
  );
}

/** Agenda: the next two weeks as a list grouped by day. */
export function Agenda({ days, items, onOpen }: { days: Date[]; items: Occurrence[]; onOpen: (o: Occurrence, el: HTMLElement) => void }) {
  const { t } = useTranslation();
  const groups = days
    .map((d) => {
      const from = ts(d);
      return { d, list: items.filter((o) => (o.allDay ? sameDay(allDayDate(o.start), d) : o.start >= from && o.start < from + DAY)) };
    })
    .filter((g) => g.list.length);
  return (
    <div className="ck-agenda">
      {groups.map(({ d, list }) => (
        <section key={d.toISOString()}>
          <h3 className="ck-agenda-day">{d.toLocaleDateString("en-GB", { weekday: "long", day: "numeric", month: "long" })}</h3>
          {list.map((o) => (
            <button key={`${o.eventId}-${o.start}`} type="button" className="ck-agenda-row" style={{ boxShadow: `inset 2px 0 0 ${o.color}`, background: fill(o.color) }} onClick={(e) => onOpen(o, e.currentTarget)}>
              <span className="ck-agenda-time">{o.allDay ? t("calendar.allDay") : `${hm(o.start)}–${hm(o.end)}`}</span>
              <span className="ck-agenda-title">{o.summary}</span>
              <span className="ck-agenda-loc">{o.location}</span>
              {o.joinUrl && <i className="ph ph-video-camera" />}
            </button>
          ))}
        </section>
      ))}
      {groups.length === 0 && <div className="mk-empty">{t("calendar.nothing")}</div>}
    </div>
  );
}

/** Mini month in the sidebar (design 5a). */
export function MiniMonth({ anchor, busyDays, onPick }: { anchor: Date; busyDays: Set<string>; onPick: (d: Date) => void }) {
  const [month, setMonth] = useState(new Date(anchor.getFullYear(), anchor.getMonth(), 1));
  useEffect(() => setMonth(new Date(anchor.getFullYear(), anchor.getMonth(), 1)), [anchor]);
  const first = month;
  const start = addDays(first, -((first.getDay() + 6) % 7));
  const today = new Date();
  const days = Array.from({ length: 42 }, (_, i) => addDays(start, i));
  return (
    <div className="ck-mini">
      <div className="ck-mini-head">
        <span>{month.toLocaleDateString("en-GB", { month: "long", year: "numeric" })}</span>
        <button type="button" className="mk-icon" onClick={() => setMonth(new Date(month.getFullYear(), month.getMonth() - 1, 1))}>
          <i className="ph ph-caret-left" />
        </button>
        <button type="button" className="mk-icon" onClick={() => setMonth(new Date(month.getFullYear(), month.getMonth() + 1, 1))}>
          <i className="ph ph-caret-right" />
        </button>
      </div>
      <div className="ck-mini-grid">
        {["M", "T", "W", "T", "F", "S", "S"].map((d, i) => (
          <span key={i} className="ck-mini-dow">
            {d}
          </span>
        ))}
        {days.map((d) => (
          <button
            key={d.toISOString()}
            type="button"
            className="ck-mini-day"
            data-out={d.getMonth() !== month.getMonth()}
            data-busy={busyDays.has(d.toDateString())}
            data-today={sameDay(d, today)}
            data-sel={sameDay(d, anchor)}
            onClick={() => onPick(d)}
          >
            {d.getDate()}
          </button>
        ))}
      </div>
    </div>
  );
}

export { fromTs };
