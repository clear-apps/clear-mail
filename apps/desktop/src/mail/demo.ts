// Design sample data (Clear Mail.dc.html › 1a), used only when the UI runs in a plain browser
// for design review. The desktop app always talks to the real engine.
import type { Account, Folder, MessageDetail, MessageSummary } from "./api";

const now = new Date(2026, 10, 13, 10, 50).getTime() / 1000;
const at = (daysAgo: number, h: number, m: number) => {
  const d = new Date(now * 1000);
  d.setDate(d.getDate() - daysAgo);
  d.setHours(h, m, 0, 0);
  return d.getTime() / 1000;
};

const accounts: Account[] = [
  {
    id: "demo",
    email: "andrei.popescu@example.com",
    displayName: "Andrei Popescu",
    provider: "generic",
    username: "andrei.popescu@example.com",
    imap: { host: "mail.example.com", port: 993, security: "tls" },
    smtp: { host: "smtp.example.com", port: 587, security: "starttls" },
    davUrl: "https://dav.example.com/",
    status: "synced",
    statusDetail: null,
    lastSync: now,
  },
];

const folders: Folder[] = [
  ["Inbox", "inbox", 12],
  ["Drafts", "drafts", 2],
  ["Sent", "sent", 0],
  ["Archive", "archive", 0],
  ["Junk", "junk", 0],
  ["Deleted", "trash", 0],
].map(([name, role, unread], i) => ({
  id: i + 1,
  accountId: "demo",
  path: String(name),
  name: String(name),
  role: String(role),
  depth: 0,
  unread: Number(unread),
  total: 40,
}));

const raw: [string, string, string, number, boolean, boolean?, boolean?][] = [
  ["Ioana Marin|ioana.marin@example.com", "Q4 budget review — final numbers before Thursday", "Attached are the final Q4 numbers and the updated proposal. The only line still open is marketing…", at(0, 10, 42), false, true],
  ["Radu Popa|radu.popa@example.com", "Re: Trade fair costs", "The stand alone came to €9.2k, invoices in the shared folder…", at(0, 10, 15), false],
  ["HR · Elena Dobre|elena.dobre@example.com", "Holiday schedule December", "Please add your days off in the calendar by the 20th…", at(0, 9, 58), false],
  ["Mihai Constantin|mihai.constantin@example.com", "Server migration this weekend", "Mail will be read-only Saturday 02:00–04:00, offline mode keeps working…", at(0, 9, 30), true],
  ["Ana Stoica|ana.stoica@example.com", "Contract draft v3 for Delta SRL", "Tracked changes are in the doc, mostly clause 7…", at(1, 16, 20), true, true],
  ["Invoices|invoices@example.com", "3 invoices waiting for approval", "Total €4,860 · oldest from 2 Nov", at(1, 11, 5), true],
  ["Dan Vasile|dan.vasile@example.com", "Lunch Thursday?", "New place near the office, 13:00 works for me", at(2, 12, 40), true],
  ["IT Helpdesk|helpdesk@example.com", "Your laptop is ready for pickup", "Ticket #4182 · 2nd floor reception", at(2, 9, 12), true],
  ["Cristina Barbu|cristina.barbu@example.com", "Q3 report — comments", "Left a few notes in Sheets, mostly the forecast tab", at(3, 15, 0), true],
  ["Clear Newsletter|noreply@news.example", "November product updates", "What's new this month…", at(1, 8, 0), true, false, true],
];

const messages: MessageSummary[] = raw.map(([from, subject, preview, date, seen, attach, bulk], i) => {
  const [name, email] = from.split("|");
  return {
    id: i + 1,
    accountId: "demo",
    folderId: 1,
    threadId: `t${i}`,
    subject,
    from: { name, email },
    date,
    preview,
    seen,
    flagged: i === 0,
    answered: false,
    hasAttachments: !!attach,
    isBulk: !!bulk,
    threadCount: i === 0 ? 4 : 1,
    pinned: false,
    snoozedUntil: null,
    hasInvite: false,
    categories: i === 0 ? ["Finance"] : i === 4 ? ["Work", "To_Do"] : [],
  };
});

const body = `<div style="font-family:inherit">Hi Andrei,<br><br>Attached are the final Q4 numbers and the updated proposal. The only line still open is marketing — we're over by about 8% after the trade fair. Radu's suggestion is in section 3 of the doc.<br><br>Could you confirm by Thursday so we can lock it in the board pack?<br><br>Thanks,<br>Ioana</div>`;

export async function demo(cmd: string, args: Record<string, unknown> = {}): Promise<unknown> {
  switch (cmd) {
    case "mail_accounts":
    case "mail_all_accounts":
      return accounts;
    case "mail_folders":
      return folders;
    case "mail_messages": {
      const focused = args.focused as boolean | null;
      const filter = args.filter as string;
      return args.folderId === 1
        ? messages.filter(
            (m) =>
              (focused === null || m.isBulk !== focused) &&
              (filter !== "unread" || !m.seen) &&
              (filter !== "flagged" || m.flagged) &&
              (filter !== "attachments" || m.hasAttachments),
          )
        : [];
    }
    case "mail_triage": {
      // Design 1b sample: the engine's local rules would give these groups and reasons.
      const why: Record<number, [string, string]> = {
        1: ["reply", "Asks you to approve · by Thursday"],
        5: ["reply", "Asks you to review · clause 7"],
        7: ["reply", "Yes/no question"],
        2: ["waiting", "You asked Radu · 2 days"],
        6: ["waiting", "You asked for approval · 1 day"],
        4: ["fyi", "You're in Cc · Sat 02:00–04:00 read-only"],
        3: ["fyi", "Deadline · by 20 Nov"],
        8: ["fyi", "Automated message"],
        9: ["fyi", "For your information"],
        10: ["fyi", "Newsletter or mailing list"],
      };
      return messages.map((m) => {
        const [bucket, reason] = why[m.id] ?? ["fyi", "For your information"];
        return { summary: m, bucket, why: reason, waitingOn: bucket === "waiting" ? m.from : null };
      });
    }
    case "mail_flagged":
      return messages.filter((m) => m.flagged);
    case "mail_search": {
      const q = String(args.query).toLowerCase();
      return messages.filter((m) => `${m.subject} ${m.from.name} ${m.preview}`.toLowerCase().includes(q));
    }
    case "mail_thread":
      return messages.filter((m) => m.threadId === args.threadId);
    case "mail_message": {
      const m = messages.find((x) => x.id === args.id)!;
      const detail: MessageDetail = {
        summary: m,
        to: [{ name: "Andrei Popescu", email: "andrei.popescu@example.com" }, { name: "Radu Popa", email: "radu.popa@example.com" }],
        cc: [{ name: "Finance team", email: "finance@example.com" }],
        replyTo: [],
        messageId: `<demo${m.id}@example.com>`,
        references: [],
        html: m.id === 1 ? body : `<p>${m.preview}</p>`,
        text: null,
        hasRemoteImages: false,
        attachments:
          m.id === 1
            ? [
                { index: 0, name: "Q4-budget-final.xlsx", mime: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet", size: 84_000 },
                { index: 1, name: "Budget-proposal.docx", mime: "application/vnd.openxmlformats-officedocument.wordprocessingml.document", size: 212_000 },
              ]
            : [],
        bodyPending: false,
        auth: { spf: "pass", dkim: "pass", dmarc: "pass" },
        security:
          m.id === 1
            ? { method: "smime", encrypted: true, decrypted: true, signature: "valid", signer: m.from.name, signerEmail: m.from.email, signerMatchesFrom: true, trusted: true, fingerprint: "3CD6D9FB94A3737FF05CB2C0C41C67AB6731580C45FDC4EB52E65CC0027F304E", signedAt: null, error: null }
            : null,
      };
      return detail;
    }
    case "mail_set_flags":
      for (const m of messages)
        if ((args.ids as number[]).includes(m.id)) {
          if (args.seen !== undefined) m.seen = args.seen as boolean;
          if (args.flagged !== undefined) m.flagged = args.flagged as boolean;
        }
      return;
    case "mail_contacts":
      return [...new Map(messages.map((m) => [m.from.email, { ...m.from, count: 1 }])).values()].filter((c) =>
        `${c.name} ${c.email}`.toLowerCase().includes(String(args.prefix).toLowerCase()),
      );
    case "archive_list":
      return [["arch-2025", "Archive 2025", 1840]];
    case "archive_create":
      return { ...accounts[0], id: "arch-new", email: args.name, displayName: args.name, protocol: "local", provider: "local" };
    case "mail_copy":
      return (args.ids as number[]).length;
    case "mail_pop3_options":
      return { leaveOnServer: true, deleteAfterDays: null };
    case "mail_set_pop3_options":
      return undefined;
    case "mail_detect":
      return {
        config: { email: args.email, displayName: "", provider: /@(gmail|googlemail).com$/i.test(String(args.email)) ? "gmail" : /@(outlook|hotmail|live).com$/i.test(String(args.email)) ? "microsoft" : "generic", username: args.email, imap: { host: "mail.example.com", port: 993, security: "tls" }, smtp: { host: "smtp.example.com", port: 587, security: "starttls" }, davUrl: "" },
        source: "autoconfig",
        auth: "password",
        note: null,
      };
    case "mail_test":
      return [
        { label: "imap-login", ok: true, detail: "mail.example.com", ms: 142 },
        { label: "imap-folders", ok: true, detail: "9", ms: 60 },
        { label: "smtp-auth", ok: true, detail: "smtp.example.com", ms: 210 },
      ];
    case "mail_outbox":
      return [];
    case "mail_local_drafts":
      return [];
    case "mail_signature":
      return "<p>Andrei Popescu · Head of Operations · Example Ltd<br>+40 721 000 000</p>";
    case "mail_queue":
      return Date.now();
    case "mail_unqueue":
      return null;
    default:
      return undefined;
  }
}
