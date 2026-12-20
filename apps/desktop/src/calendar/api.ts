import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { live } from "../mail/api";
import { calDemo } from "./demo";

export interface CalendarInfo {
  id: number;
  accountId: string | null;
  name: string;
  color: string;
  url: string;
  /** "graph": a Microsoft 365 calendar (optional connector). */
  kind: "local" | "caldav" | "graph" | "subscription";
  owner: string;
  permission: "owner" | "edit" | "read" | "freebusy";
  shared: boolean;
  visible: boolean;
}
export interface Attendee { email: string; name: string; partstat: string; role: string; cutype: string }
export interface CalEvent {
  uid: string;
  sequence: number;
  summary: string;
  description: string;
  location: string;
  start: number;
  end: number;
  allDay: boolean;
  tzid: string | null;
  rrule: string | null;
  exdates: number[];
  recurrenceId: number | null;
  organizer: Attendee | null;
  attendees: Attendee[];
  status: string;
  transp: string;
  class: string;
  url: string | null;
  alarmMinutes: number | null;
  joinUrl: string | null;
  platform: string | null;
  busyStatus: string | null;
}
export interface Occurrence {
  eventId: number;
  calendarId: number;
  color: string;
  start: number;
  end: number;
  allDay: boolean;
  summary: string;
  location: string;
  joinUrl: string | null;
  platform: string | null;
  status: string;
  transp: string;
  busyStatus: string | null;
  myStatus: string | null;
  recurring: boolean;
  hasAttendees: boolean;
  organizerIsMe: boolean;
  private: boolean;
}
export interface EventDetail { id: number; calendar: CalendarInfo; event: CalEvent; editable: boolean; organizerIsMe: boolean; myStatus: string | null }
export interface EventInput {
  calendarId: number;
  summary: string;
  location: string;
  description: string;
  start: number;
  end: number;
  allDay: boolean;
  rrule: string | null;
  attendees: Attendee[];
  alarmMinutes: number | null;
  transp: string;
  class: string;
  joinUrl: string | null;
  busyStatus: string | null;
}
export interface Conflict { summary: string; start: number; end: number }
export interface InviteInfo {
  method: string;
  event: CalEvent;
  accountId: string;
  existingEventId: number | null;
  myStatus: string | null;
  conflicts: Conflict[];
  organizerIsMe: boolean;
  replied: Attendee | null;
}
export interface BusyBlock { start: number; end: number; status: "busy" | "tentative" | "oof"; label: string | null }
export interface FreeBusy { email: string; known: boolean; blocks: BusyBlock[] }
export interface Reminder { eventId: number; start: number; summary: string; location: string; joinUrl: string | null; platform: string | null; minutes: number }

function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  return live ? invoke<T>(cmd, args) : (calDemo(cmd, args) as Promise<T>);
}

export const cal = {
  calendars: () => call<CalendarInfo[]>("cal_calendars"),
  updateCalendar: (id: number, patch: { name?: string; color?: string; visible?: boolean }) => call<void>("cal_update_calendar", { id, ...patch }),
  removeCalendar: (id: number) => call<void>("cal_remove_calendar", { id }),
  addSubscription: (url: string, name: string) => call<number>("cal_add_subscription", { url, name }),
  sync: () => call<void>("cal_sync"),
  occurrences: (from: number, to: number) => call<Occurrence[]>("cal_occurrences", { from, to }),
  event: (id: number) => call<EventDetail>("cal_event", { id }),
  save: (input: EventInput, id: number | null, send: boolean) => call<number>("cal_save_event", { input, id, send }),
  remove: (id: number, occurrence: number | null, notify: boolean) => call<void>("cal_delete_event", { id, occurrence, notify }),
  invite: (messageId: number) => call<InviteInfo | null>("cal_invite", { messageId }),
  respond: (messageId: number, partstat: string, calendarId: number | null, sendReply: boolean, comment?: string) =>
    call<number>("cal_respond", { messageId, partstat, calendarId, sendReply, comment }),
  propose: (messageId: number, start: number, end: number, comment?: string) => call<void>("cal_propose", { messageId, start, end, comment }),
  applyItip: (messageId: number) => call<void>("cal_apply_itip", { messageId }),
  freeBusy: (emails: string[], from: number, to: number) => call<FreeBusy[]>("cal_free_busy", { emails, from, to }),
  suggest: (emails: string[], dayStart: number, minutes: number) => call<number[]>("cal_suggest", { emails, dayStart, minutes }),
};

export function onCalendarChanged(cb: () => void): () => void {
  if (!live) return () => {};
  let off: (() => void) | undefined;
  let cancelled = false;
  void listen<{ kind: string }>("mail:changed", (e) => e.payload.kind === "calendar" && cb()).then((u) => (cancelled ? u() : (off = u)));
  return () => {
    cancelled = true;
    off?.();
  };
}

export function onReminder(cb: (r: Reminder) => void): () => void {
  if (!live) return () => {};
  let off: (() => void) | undefined;
  let cancelled = false;
  void listen<Reminder>("calendar:reminder", (e) => cb(e.payload)).then((u) => (cancelled ? u() : (off = u)));
  return () => {
    cancelled = true;
    off?.();
  };
}

/** Platform monogram + name (design 6a "Recognised automatically"). */
export const PLATFORMS: Record<string, [string, string]> = {
  teams: ["T", "Microsoft Teams"],
  zoom: ["Z", "Zoom"],
  webex: ["W", "Webex"],
  meet: ["G", "Google Meet"],
  goto: ["GT", "GoTo Meeting"],
  jitsi: ["J", "Jitsi"],
  clear: ["C", "Clear Meet"],
  slack: ["S", "Slack huddle"],
  whereby: ["WB", "Whereby"],
};
