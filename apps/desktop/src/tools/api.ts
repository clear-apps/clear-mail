import { invoke } from "@tauri-apps/api/core";
import { live, type MessageSummary } from "../mail/api";

export interface Condition { field: string; op: string; value: string }
export interface RuleAction { kind: string; value: string }
export interface Rule {
  id: string;
  name: string;
  enabled: boolean;
  matchMode: "all" | "any";
  conditions: Condition[];
  actions: RuleAction[];
  exceptions: Condition[];
  stop: boolean;
  accounts: string[];
}
export interface RuleStatus { accountId: string; email: string; mode: "server" | "desktop" | "unknown"; detail: string }
export interface OutOfOffice {
  enabled: boolean;
  from: number | null;
  until: number | null;
  subject: string;
  internalHtml: string;
  external: "none" | "contacts" | "everyone";
  externalHtml: string;
  accounts: string[];
  days: number;
  blockCalendar: boolean;
  declineInvites: boolean;
  cancelMeetings?: boolean;
  pauseNotifications?: boolean;
  forwardUrgentTo: string;
}
export interface PersonHit { contactId: number | null; name: string; email: string; detail: string }
export interface EventHit { eventId: number; summary: string; start: number; location: string }
export interface TaskHit { taskId: number; title: string; due: number | null }
export interface SearchResults { mail: MessageSummary[]; people: PersonHit[]; events: EventHit[]; tasks: TaskHit[]; indexed: number; accounts: number; ms: number }
export interface ImportJob {
  id: string;
  file: string;
  kind: string;
  size: number;
  target: string;
  done: number;
  skipped: number;
  failed: number;
  status: "running" | "done" | "error" | "cancelled";
  error: string | null;
  folders: [string, number][];
}

export interface TransferOptions {
  source: string;
  sourceFile?: string | null;
  dest: string | null;
  newArchive: string | null;
  under: string | null;
  before: number | null;
  remove: boolean;
  includeTrash: boolean;
}
export interface RkaCheck { count: number; damaged: [string, string, number][]; manifestOk: boolean; verifiable: boolean }

const demoRules: Rule[] = [
  {
    id: "r1",
    name: "Invoices → Accounting",
    enabled: true,
    matchMode: "all",
    conditions: [
      { field: "from", op: "domain", value: "eon.ro, orange.ro, digi.ro" },
      { field: "subject", op: "contains", value: "invoice" },
    ],
    actions: [
      { kind: "move", value: "Accounting" },
      { kind: "flag", value: "" },
      { kind: "forward", value: "contabilitate@example.com" },
    ],
    exceptions: [],
    stop: true,
    accounts: [],
  },
  { id: "r2", name: "Newsletters skip inbox", enabled: true, matchMode: "any", conditions: [{ field: "header:List-Id", op: "contains", value: "" }], actions: [{ kind: "move", value: "Newsletters" }], exceptions: [], stop: false, accounts: [] },
  { id: "r3", name: "CEO → flag", enabled: false, matchMode: "all", conditions: [{ field: "from", op: "is", value: "mihai.constantin@example.com" }], actions: [{ kind: "flag", value: "" }], exceptions: [], stop: false, accounts: [] },
];

async function demo(cmd: string, args: Record<string, unknown> = {}): Promise<unknown> {
  switch (cmd) {
    case "rules_list":
      return demoRules;
    case "rules_sync":
    case "rules_status":
    case "rules_save":
    case "ooo_set":
      return [{ accountId: "demo", email: "andrei.popescu@example.com", mode: "server", detail: "Sieve on mail.example.com" }];
    case "rules_count":
      return 128;
    case "rules_preview":
      return 'require ["copy", "fileinto", "imap4flags"];\n\n# rule: Invoices → Accounting\nif allof (address :domain :is "from" ["eon.ro", "orange.ro", "digi.ro"], header :contains "subject" "invoice") {\n  fileinto "Accounting";\n  addflag "\\\\Flagged";\n  redirect :copy "contabilitate@example.com";\n  stop;\n}';
    case "ooo_get":
      return {
        enabled: true,
        from: new Date(2026, 10, 17, 18).getTime() / 1000,
        until: new Date(2026, 10, 24, 9).getTime() / 1000,
        subject: "Out of office",
        internalHtml: "I'm away until Monday 24 November with limited access to email. For anything urgent on the Q4 budget, contact Radu Popa (radu.popa@example.com). I'll reply when I'm back.",
        external: "contacts",
        externalHtml: "",
        accounts: [],
        days: 4,
        blockCalendar: true,
        declineInvites: true,
        forwardUrgentTo: "radu.popa@example.com",
      } satisfies OutOfOffice;
    case "search_all": {
      const q = String(args.query).toLowerCase();
      const { demo: mailDemo } = await import("../mail/demo");
      const mail = ((await mailDemo("mail_search", { query: q.replace(/\w+:\S+/g, "").trim() || "q4" })) as MessageSummary[]) ?? [];
      return {
        mail,
        people: [{ contactId: 4, name: "Ioana Marin", email: "ioana.marin@example.com", detail: "Finance Lead · Example Ltd" }],
        events: [{ eventId: 11, summary: "Q4 budget — final decision", start: new Date(2026, 10, 16, 14).getTime() / 1000, location: "Board Room" }],
        tasks: [{ taskId: 1, title: "Approve Q4 budget transfer", due: Date.UTC(2026, 10, 19) / 1000 }],
        indexed: 214380,
        accounts: 5,
        ms: 28,
      } satisfies SearchResults;
    }
    case "import_jobs":
      return [
        {
          id: "j1",
          file: "Andrei_Outlook_2019-2024.pst",
          kind: "pst",
          size: 4.2e9,
          target: "demo",
          done: 39210,
          skipped: 412,
          failed: 0,
          status: "running",
          error: null,
          folders: [
            ["Imported/Andrei_Outlook/Inbox", 18240],
            ["Imported/Andrei_Outlook/Sent Items", 9310],
            ["Imported/Andrei_Outlook/Clients/Delta SRL", 2210],
          ],
        },
      ] satisfies ImportJob[];
    case "transfer_start":
      return "t1";
    case "rka_verify":
      return { count: 48210, damaged: [], manifestOk: true, verifiable: true } satisfies RkaCheck;
    case "export_account_rka":
      return 48210;
    case "storage_info":
      return [6.2e9, "C:\\Users\\andrei\\AppData\\Local\\io.github.clearapps.mail\\mail"];
    default:
      return undefined;
  }
}

function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  return live ? invoke<T>(cmd, args) : (demo(cmd, args) as Promise<T>);
}

export const tools = {
  rules: () => call<Rule[]>("rules_list"),
  saveRule: (rule: Rule) => call<RuleStatus[]>("rules_save", { rule }),
  deleteRule: (id: string) => call<RuleStatus[]>("rules_delete", { id }),
  reorderRules: (ids: string[]) => call<RuleStatus[]>("rules_reorder", { ids }),
  ruleStatus: () => call<RuleStatus[]>("rules_status"),
  /** Read the servers' filters (webmail edits) and write Clear's back. */
  syncRules: () => call<RuleStatus[]>("rules_sync"),
  /** Gmail mailFilters.xml: export Clear's rules / import Gmail's filters. */
  exportGmailFilters: (accountId: string | null, path: string) => call<[number, number]>("rules_export_gmail", { accountId, path }),
  importGmailFilters: (path: string, accountId: string) => call<number>("rules_import_gmail", { path, accountId }),
  sievePreview: (accountId: string) => call<string>("rules_preview", { accountId }),
  countMatches: (rule: Rule) => call<number>("rules_count", { rule }),
  runRule: (id: string) => call<number>("rules_run", { id }),
  ooo: () => call<OutOfOffice>("ooo_get"),
  setOoo: (ooo: OutOfOffice) => call<RuleStatus[]>("ooo_set", { ooo }),
  oooClearMeetings: (from: number, until: number) => call<number>("ooo_clear_meetings", { from, until }),
  search: (query: string) => call<SearchResults>("search_all", { query }),
  importStart: (path: string, accountId: string | null, skipDuplicates: boolean) => call<string>("import_start", { path, accountId, skipDuplicates }),
  importJobs: () => call<ImportJob[]>("import_jobs"),
  importCancel: (id: string) => call<void>("import_cancel", { id }),
  exportFolder: (folderId: number, path: string) => call<number>("export_folder", { folderId, path }),
  /** Whole account / archive (folder tree included) to an Outlook .pst. */
  exportAccountPst: (accountId: string, path: string) => call<number>("export_account_pst", { accountId, path }),
  /** Calendar, contacts and tasks as an Outlook data file. */
  exportItemsPst: (path: string) => call<number>("export_items_pst", { path }),
  storage: () => call<[number, string]>("storage_info"),
  /** Copy or move a whole mailbox (read from the server) into an archive or another account. */
  transferStart: (options: TransferOptions) => call<string>("transfer_start", { options }),
  /** Whole archive / POP3 mailbox to a .rka file (folders, flags, SHA-256 per message). */
  exportAccountRka: (accountId: string, path: string) => call<number>("export_account_rka", { accountId, path }),
  rkaVerify: (path: string) => call<RkaCheck>("rka_verify", { path }),
};
