// Design sample data (Clear Mail Screens.dc.html › 5a), only for previewing the UI in a plain browser.
import type { CalendarInfo, EventDetail, Occurrence } from "./api";

const cals: CalendarInfo[] = [
  ["Andrei Popescu", 289, false, "owner", ""],
  ["Finance team", 190, false, "owner", ""],
  ["Personal", 330, false, "owner", ""],
  ["Ioana Marin", 60, true, "read", "Ioana Marin"],
  ["Sales", 145, true, "edit", "Radu Popa"],
  ["Board Room", 20, true, "read", "Rooms"],
].map(([name, h, shared, permission, owner], i) => ({
  id: i + 1,
  accountId: "demo",
  name: String(name),
  color: `oklch(0.72 0.11 ${h})`,
  url: "",
  kind: "caldav",
  owner: String(owner),
  permission: permission as CalendarInfo["permission"],
  shared: Boolean(shared),
  visible: true,
}));

const day = (d: number, h: number, m = 0) => new Date(2026, 10, d, h, m).getTime() / 1000;
const raw: [number, string, number, number, number, number, string, string?][] = [
  [1, "Stand-up", 9, 9, 30, 15, "Daily"],
  [2, "Budget prep", 10, 10, 0, 90, "Finance"],
  [4, "Lunch with Ioana", 10, 13, 0, 60, "Bistro"],
  [1, "Stand-up", 10, 9, 30, 15, "Daily"],
  [3, "Delta SRL contract call", 11, 11, 0, 60, "Board Room", "https://teams.microsoft.com/l/meetup-join/demo"],
  [1, "Stand-up", 11, 9, 30, 15, "Daily"],
  [5, "Sales pipeline review", 12, 14, 0, 60, "Radu Popa"],
  [1, "Board pack dry-run", 13, 11, 0, 45, "Ioana"],
  [6, "Interview · sysadmin", 13, 14, 30, 60, "Board Room"],
  [1, "Delta SRL clause 7", 18, 14, 0, 60, "Teams", "https://teams.microsoft.com/l/meetup-join/demo2"],
  [2, "Q4 budget — final decision", 16, 14, 0, 30, "Board Room"],
  [3, "Gym", 14, 10, 0, 60, ""],
];

const occ: Occurrence[] = raw.map(([c, summary, d, h, m, dur, location, join], i) => ({
  eventId: i + 1,
  calendarId: c,
  color: cals[c - 1].color,
  start: day(d, h, m),
  end: day(d, h, m) + dur * 60,
  allDay: false,
  summary,
  location,
  joinUrl: join ?? null,
  platform: join ? "teams" : null,
  status: "CONFIRMED",
  transp: "OPAQUE",
  busyStatus: null,
  myStatus: null,
  recurring: summary === "Stand-up",
  hasAttendees: true,
  organizerIsMe: c === 1,
  private: false,
}));
occ.push({ ...occ[0], eventId: 99, summary: "Holiday deadline (HR)", allDay: true, start: Date.UTC(2026, 10, 12) / 1000, end: Date.UTC(2026, 10, 13) / 1000, calendarId: 2, color: cals[1].color });

export async function calDemo(cmd: string, args: Record<string, unknown> = {}): Promise<unknown> {
  switch (cmd) {
    case "cal_calendars":
      return cals;
    case "cal_occurrences": {
      const visible = new Set(cals.filter((c) => c.visible).map((c) => c.id));
      return occ.filter((o) => visible.has(o.calendarId) && o.start < Number(args.to) && o.end > Number(args.from));
    }
    case "cal_update_calendar": {
      const c = cals.find((x) => x.id === args.id);
      if (c && typeof args.visible === "boolean") c.visible = args.visible;
      if (c && typeof args.color === "string") c.color = args.color;
      return;
    }
    case "cal_event": {
      const o = occ.find((x) => x.eventId === args.id)!;
      const detail: EventDetail = {
        id: o.eventId,
        calendar: cals[o.calendarId - 1],
        editable: !cals[o.calendarId - 1].shared,
        organizerIsMe: o.organizerIsMe,
        myStatus: null,
        event: {
          uid: `demo-${o.eventId}`,
          sequence: 0,
          summary: o.summary,
          description: "",
          location: o.location,
          start: o.start,
          end: o.end,
          allDay: o.allDay,
          tzid: "Europe/Bucharest",
          rrule: o.recurring ? "FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR" : null,
          exdates: [],
          recurrenceId: null,
          organizer: { email: "andrei.popescu@example.com", name: "Andrei Popescu", partstat: "ACCEPTED", role: "CHAIR", cutype: "INDIVIDUAL" },
          attendees: [
            { email: "ioana.marin@example.com", name: "Ioana Marin", partstat: "ACCEPTED", role: "REQ-PARTICIPANT", cutype: "INDIVIDUAL" },
            { email: "radu.popa@example.com", name: "Radu Popa", partstat: "TENTATIVE", role: "REQ-PARTICIPANT", cutype: "INDIVIDUAL" },
          ],
          status: "CONFIRMED",
          transp: "OPAQUE",
          class: "PUBLIC",
          url: null,
          alarmMinutes: 15,
          joinUrl: o.joinUrl,
          platform: o.platform,
          busyStatus: null,
        },
      };
      return detail;
    }
    case "cal_free_busy": {
      const emails = args.emails as string[];
      return emails.map((email, i) => ({
        email,
        known: i < 3,
        blocks:
          i < 3
            ? [
                { start: day(16, 9 + i, 0), end: day(16, 10 + i, 0), status: "busy", label: null },
                { start: day(16, 15, 0), end: day(16, 15, 30 + i * 10), status: i === 1 ? "tentative" : "busy", label: null },
                ...(i === 2 ? [{ start: day(16, 11, 0), end: day(16, 12, 30), status: "oof", label: null }] : []),
              ]
            : [],
      }));
    }
    case "cal_suggest":
      return [day(16, 13, 0), day(16, 14, 0), day(16, 16, 30)];
    case "cal_invite":
      return null;
    case "cal_save_event":
      return 1;
    default:
      return undefined;
  }
}
