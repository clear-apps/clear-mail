/** Apps on the rail, in design order (Mail 1a). `milestone` = build-order step that delivers the app. */
export const APPS = [
  { id: "mail", icon: "ph-envelope-simple", milestone: 2 },
  { id: "calendar", icon: "ph-calendar-blank", milestone: 2 },
  { id: "contacts", icon: "ph-address-book", milestone: 2 },
  { id: "tasks", icon: "ph-check-square", milestone: 2 },
] as const;

/** Clear Docs and Clear Sheets are part of this build (the Clear Mail source has neither). */
export const HAS_SUITE: boolean = APPS.some((a) => (a.id as string) === "docs");

export type AppId = (typeof APPS)[number]["id"];

/** Clear is three programs for the user (owner 2026-12-18): Clear Mail (mail, calendar, contacts,
 *  tasks, like Outlook), Clear Docs (like Word) and Clear Sheets (like Excel). Each window belongs
 *  to one of them and shows only its own apps; one installation, shared accounts and settings. */
export type Suite = "mail" | "docs" | "sheets";
export const suiteOf = (app: AppId): Suite => ((app as string) === "docs" ? "docs" : (app as string) === "sheets" ? "sheets" : "mail");
export const SUITE_TITLE: Record<Suite, string> = { mail: "Clear Mail", docs: "Clear Docs", sheets: "Clear Sheets" };
