import { invoke, isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { demo } from "./demo";

export type Security = "tls" | "starttls" | "none";
export interface ServerConfig { host: string; port: number; security: Security }
export interface AccountConfig {
  /** "imap" (folders on the server) | "pop3" (downloaded to folders on this computer) */
  protocol?: "imap" | "pop3" | "local" | "dav" | "jmap" | "ews";
  email: string;
  displayName: string;
  provider: string;
  username: string;
  imap: ServerConfig;
  smtp: ServerConfig;
  /** CalDAV/CardDAV base URL (optional). */
  davUrl: string;
}
export interface Pop3Options { leaveOnServer: boolean; deleteAfterDays: number | null }
export interface Account extends AccountConfig {
  id: string;
  status: "synced" | "syncing" | "error" | "needs-password";
  statusDetail: string | null;
  lastSync: number | null;
}
export interface Detected { config: AccountConfig; source: string; auth: "password" | "app-password" | "oauth"; note: string | null }
export interface Check { label: string; ok: boolean; detail: string; ms: number }
export interface Folder { id: number; accountId: string; path: string; name: string; role: string; depth: number; unread: number; total: number }
export interface Address { name: string; email: string }
export interface MessageSummary {
  id: number;
  accountId: string;
  folderId: number;
  threadId: string;
  subject: string;
  from: Address;
  date: number;
  preview: string;
  seen: boolean;
  flagged: boolean;
  answered: boolean;
  hasAttachments: boolean;
  isBulk: boolean;
  threadCount: number;
  pinned: boolean;
  snoozedUntil: number | null;
  hasInvite: boolean;
  /** Category keywords. */
  categories: string[];
}
/** Layout 1b: a message sorted by the local triage rules. */
export interface Triaged {
  summary: MessageSummary;
  bucket: "reply" | "waiting" | "fyi";
  /** Why it is in this group, e.g. "Asks you to approve · by Thursday". */
  why: string;
  /** Waiting on others: who should answer. */
  waitingOn: Address | null;
}
export interface Attachment { index: number; name: string; mime: string; size: number }
export interface SecurityInfo {
  method: "smime" | "pgp";
  encrypted: boolean;
  decrypted: boolean;
  signature: "none" | "valid" | "invalid" | "unknown";
  signer: string | null;
  signerEmail: string | null;
  signerMatchesFrom: boolean;
  trusted: boolean;
  fingerprint: string | null;
  signedAt: number | null;
  error: string | null;
  /** S/MIME: "good" | "revoked" | "unknown"; null = not checked yet. */
  revocation?: "good" | "revoked" | "unknown" | null;
  revocationDetail?: string | null;
}
export interface MessageDetail {
  summary: MessageSummary;
  to: Address[];
  cc: Address[];
  replyTo: Address[];
  messageId: string;
  references: string[];
  html: string | null;
  text: string | null;
  hasRemoteImages: boolean;
  attachments: Attachment[];
  bodyPending: boolean;
  auth: { spf: string; dkim: string; dmarc: string } | null;
  /** S/MIME or OpenPGP status (null for ordinary mail). */
  security: SecurityInfo | null;
  /** Microsoft Purview / IRM protected (message.rpmsg): only Microsoft can open it. */
  rightsProtected?: boolean;
}
export interface Outgoing {
  accountId: string;
  to: Address[];
  cc: Address[];
  bcc: Address[];
  subject: string;
  html: string;
  text: string;
  inReplyTo: string | null;
  references: string[];
  attachments: { path: string }[];
  highImportance: boolean;
  readReceipt: boolean;
  replyToMessage: number | null;
  draftId?: string | null;
  security?: { sign: boolean; encrypt: boolean; method: "smime" | "pgp" | null } | null;
  /** Voting buttons (choices); empty = none. */
  voting?: string[];
}
export interface Contact { name: string; email: string; count: number }
export interface OutboxItem { id: number; accountId: string; subject: string; to: Address[]; sendAt: number; status: "queued" | "sending" | "failed"; attempts: number; lastError: string | null }
export interface DraftData {
  id: string;
  accountId: string;
  to: Address[];
  cc: Address[];
  bcc: Address[];
  subject: string;
  html: string;
  inReplyTo: string | null;
  references: string[];
  replyToMessage: number | null;
  attachments: string[];
}
export interface NewMailAlert { accountId: string; messageId: number; from: string; subject: string; preview: string }

/** True when running inside the desktop app; in a plain browser the UI shows design sample data. */
export const live = isTauri();

function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  return live ? invoke<T>(cmd, args) : (demo(cmd, args) as Promise<T>);
}

export const mail = {
  detect: (email: string) => call<Detected>("mail_detect", { email }),
  test: (config: AccountConfig, password: string) => call<Check[]>("mail_test", { config, password }),
  addAccount: (config: AccountConfig, password: string) => call<Account>("mail_add_account", { config, password }),
  updateAccount: (id: string, config: AccountConfig, password?: string) => call<void>("mail_update_account", { id, config, password }),
  removeAccount: (id: string) => call<void>("mail_remove_account", { id }),
  accounts: () => call<Account[]>("mail_accounts"),
  /** Mail accounts plus calendar & contacts-only ones (protocol "dav"). */
  allAccounts: () => call<Account[]>("mail_all_accounts"),
  createArchive: (name: string) => call<Account>("archive_create", { name }),
  archives: () => call<[string, string, number][]>("archive_list"),
  createLocalFolder: (accountId: string, path: string) => call<Folder>("folder_create_local", { accountId, path }),
  copy: (ids: number[], folderId: number) => call<number>("mail_copy", { ids, folderId }),
  pop3Options: (accountId: string) => call<Pop3Options>("mail_pop3_options", { accountId }),
  setPop3Options: (accountId: string, options: Pop3Options) => call<void>("mail_set_pop3_options", { accountId, options }),
  folders: (accountId?: string) => call<Folder[]>("mail_folders", { accountId }),
  messages: (folderId: number, focused: boolean | null, filter: string, offset: number, limit: number) =>
    call<MessageSummary[]>("mail_messages", { folderId, focused, filter, offset, limit }),
  triage: (limit: number) => call<Triaged[]>("mail_triage", { limit }),
  flagged: (offset: number, limit: number) => call<MessageSummary[]>("mail_flagged", { accountId: null, offset, limit }),
  search: (query: string) => call<MessageSummary[]>("mail_search", { query }),
  thread: (accountId: string, threadId: string) => call<MessageSummary[]>("mail_thread", { accountId, threadId }),
  message: (id: number) => call<MessageDetail>("mail_message", { id }),
  setFlags: (ids: number[], seen?: boolean, flagged?: boolean) => call<void>("mail_set_flags", { ids, seen, flagged }),
  move: (ids: number[], role: string | null, folderId?: number) => call<void>("mail_move", { ids, role, folderId }),
  /** Queue for sending: delay = Undo window in seconds, or sendAt (unix seconds) for Send later. */
  queue: (message: Outgoing, opts: { delay?: number; sendAt?: number }) => call<number>("mail_queue", { message, delay: opts.delay, sendAt: opts.sendAt }),
  unqueue: (id: number) => call<Outgoing | null>("mail_unqueue", { id }),
  outbox: () => call<OutboxItem[]>("mail_outbox"),
  outboxRetry: (id: number) => call<void>("mail_outbox_retry", { id }),
  saveDraft: (draft: DraftData) => call<void>("mail_save_draft", { draft }),
  deleteDraft: (id: string, accountId: string) => call<void>("mail_delete_draft", { id, accountId }),
  localDrafts: () => call<DraftData[]>("mail_local_drafts"),
  draftFromMessage: (id: number) => call<DraftData>("mail_draft_from_message", { id }),
  signature: (accountId: string) => call<string>("mail_signature", { accountId }),
  setSignature: (accountId: string, html: string) => call<void>("mail_set_signature", { accountId, html }),
  pin: (ids: number[], pinned: boolean) => call<void>("mail_pin", { ids, pinned }),
  snooze: (ids: number[], until: number | null) => call<void>("mail_snooze", { ids, until }),
  sync: (accountId?: string) => call<void>("mail_sync", { accountId }),
  contacts: (prefix: string) => call<Contact[]>("mail_contacts", { prefix }),
  saveAttachment: (id: number, index: number, path: string) => call<string>("mail_save_attachment", { id, index, path }),
  openAttachment: (id: number, index: number) => call<void>("mail_open_attachment", { id, index }),
  attachmentsToTemp: (id: number, indexes: number[]) => call<string[]>("mail_attachments_to_temp", { id, indexes }),
};

export function onNewMail(cb: (a: NewMailAlert) => void): () => void {
  if (!live) return () => {};
  let off: (() => void) | undefined;
  let cancelled = false;
  void listen<NewMailAlert>("mail:new", (e) => cb(e.payload)).then((u) => (cancelled ? u() : (off = u)));
  return () => {
    cancelled = true;
    off?.();
  };
}

/** Subscribe to engine changes. Returns an unsubscribe function. */
export function onMailChanged(cb: (kind: string, account: string) => void): () => void {
  if (!live) return () => {};
  let off: (() => void) | undefined;
  let cancelled = false;
  void listen<{ kind: string; account: string }>("mail:changed", (e) => cb(e.payload.kind, e.payload.account)).then((u) => {
    if (cancelled) u();
    else off = u;
  });
  return () => {
    cancelled = true;
    off?.();
  };
}
