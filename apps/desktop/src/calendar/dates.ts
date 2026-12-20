// Local-time date helpers. Event times are unix seconds; all-day events are midnight UTC of their date.
export type View = "day" | "workweek" | "week" | "month" | "agenda";

export const DAY = 86_400;

export function startOfDay(d: Date): Date {
  const x = new Date(d);
  x.setHours(0, 0, 0, 0);
  return x;
}

export function addDays(d: Date, n: number): Date {
  const x = new Date(d);
  x.setDate(x.getDate() + n);
  return x;
}

/** Monday-based week (Romania / ISO). */
export function startOfWeek(d: Date): Date {
  const x = startOfDay(d);
  const dow = (x.getDay() + 6) % 7;
  return addDays(x, -dow);
}

export function startOfMonth(d: Date): Date {
  return new Date(d.getFullYear(), d.getMonth(), 1);
}

export const ts = (d: Date) => Math.floor(d.getTime() / 1000);
export const fromTs = (t: number) => new Date(t * 1000);

export function sameDay(a: Date, b: Date) {
  return a.getFullYear() === b.getFullYear() && a.getMonth() === b.getMonth() && a.getDate() === b.getDate();
}

/** The local calendar date an all-day event (midnight UTC) belongs to. */
export function allDayDate(t: number): Date {
  const u = new Date(t * 1000);
  return new Date(u.getUTCFullYear(), u.getUTCMonth(), u.getUTCDate());
}

/** Midnight UTC for a local calendar date (how all-day events are stored). */
export function utcMidnight(d: Date): number {
  return Date.UTC(d.getFullYear(), d.getMonth(), d.getDate()) / 1000;
}

/** Visible days for a view. */
export function rangeFor(view: View, anchor: Date): { days: Date[]; from: Date; to: Date } {
  if (view === "day") {
    const s = startOfDay(anchor);
    return { days: [s], from: s, to: addDays(s, 1) };
  }
  if (view === "workweek" || view === "week") {
    const s = startOfWeek(anchor);
    const n = view === "week" ? 7 : 5;
    const days = Array.from({ length: n }, (_, i) => addDays(s, i));
    return { days, from: s, to: addDays(s, n) };
  }
  if (view === "month") {
    const s = startOfWeek(startOfMonth(anchor));
    const days = Array.from({ length: 42 }, (_, i) => addDays(s, i));
    return { days, from: s, to: addDays(s, 42) };
  }
  const s = startOfDay(anchor);
  return { days: Array.from({ length: 14 }, (_, i) => addDays(s, i)), from: s, to: addDays(s, 14) };
}

export function step(view: View, anchor: Date, dir: 1 | -1): Date {
  if (view === "day") return addDays(anchor, dir);
  if (view === "month") return new Date(anchor.getFullYear(), anchor.getMonth() + dir, 1);
  if (view === "agenda") return addDays(anchor, 14 * dir);
  return addDays(anchor, 7 * dir);
}

const fmt = (d: Date, o: Intl.DateTimeFormatOptions) => d.toLocaleDateString("en-GB", o);

/** Toolbar title, e.g. "9 – 15 November 2026" (design 5a). */
export function rangeTitle(view: View, anchor: Date): string {
  const { from, to } = rangeFor(view, anchor);
  const last = addDays(to, -1);
  if (view === "day") return fmt(from, { weekday: "long", day: "numeric", month: "long", year: "numeric" });
  if (view === "month") return fmt(anchor, { month: "long", year: "numeric" });
  if (from.getMonth() === last.getMonth()) return `${from.getDate()} – ${last.getDate()} ${fmt(last, { month: "long", year: "numeric" })}`;
  if (from.getFullYear() === last.getFullYear()) return `${fmt(from, { day: "numeric", month: "short" })} – ${fmt(last, { day: "numeric", month: "short", year: "numeric" })}`;
  return `${fmt(from, { day: "numeric", month: "short", year: "numeric" })} – ${fmt(last, { day: "numeric", month: "short", year: "numeric" })}`;
}

export const hm = (t: number) => fromTs(t).toLocaleTimeString("en-GB", { hour: "2-digit", minute: "2-digit" });

export function timeRange(start: number, end: number, allDay: boolean): string {
  if (allDay) return "All day";
  return `${hm(start)}–${hm(end)}`;
}

/** "Mon 16 Nov 2026" */
export const longDate = (d: Date) => fmt(d, { weekday: "short", day: "numeric", month: "short", year: "numeric" });

/** yyyy-mm-dd and hh:mm for <input type=date|time>. */
export const toDateInput = (d: Date) => `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
export const toTimeInput = (d: Date) => `${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}`;
export function fromInputs(date: string, time: string): Date {
  const [y, m, d] = date.split("-").map(Number);
  const [h, mi] = (time || "00:00").split(":").map(Number);
  return new Date(y, m - 1, d, h, mi);
}

/** Assign side-by-side columns to overlapping timed events in one day. */
export function layoutDay<T extends { start: number; end: number }>(items: T[]): (T & { col: number; cols: number })[] {
  const sorted = [...items].sort((a, b) => a.start - b.start || b.end - a.end);
  const out: (T & { col: number; cols: number })[] = [];
  let group: (T & { col: number; cols: number })[] = [];
  let groupEnd = -Infinity;
  const flush = () => {
    const cols = Math.max(1, ...group.map((g) => g.col + 1));
    group.forEach((g) => (g.cols = cols));
    out.push(...group);
    group = [];
  };
  for (const it of sorted) {
    if (it.start >= groupEnd && group.length) flush();
    const used = new Set(group.filter((g) => g.end > it.start).map((g) => g.col));
    let col = 0;
    while (used.has(col)) col++;
    group.push({ ...it, col, cols: 1 });
    groupEnd = Math.max(groupEnd === -Infinity ? it.end : groupEnd, it.end);
  }
  if (group.length) flush();
  return out;
}
