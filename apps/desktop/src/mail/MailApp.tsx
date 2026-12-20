import { useCallback, useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import type { SyncState } from "@clear/ui";
import {
  live,
  mail,
  onMailChanged,
  onNewMail,
  type Account,
  type DraftData,
  type Folder,
  type MessageDetail,
  type MessageSummary,
  type Outgoing,
  type OutboxItem,
  type Triaged,
} from "./api";
import { FolderPane, type FolderKey } from "./FolderPane";
import { MessageList, type Filter, type Tab } from "./MessageList";
import { ReadingPane, type MailAction, type ReplyKind } from "./ReadingPane";
import { BulkPane } from "./BulkPane";
import { OutboxView } from "./OutboxView";
import { MoveDialog } from "./Pickers";
import { MessageMenu } from "./MessageMenu";
import { Compose } from "./Compose";
import { AccountSetup } from "./AccountSetup";
import { MailRibbon } from "./MailRibbon";
import { DayPane, DecisionBanner, LAYOUTS, PeoplePanel, TodayStream, TriageList, participants, triageOrder, type Layout } from "./layouts";
import { QuickStepsDialog, SweepDialog, steps, type QuickStep, type SearchFolder } from "./steps";
import { absoluteTime, addrToString, escapeHtml, prefixSubject, textToHtml } from "./format";
import { onIntent, request, take } from "../shell/intents";
import { tasks as taskApi } from "../people/api";
import "./mail.css";

const PAGE = 80;
const UNDO_SECONDS = 5;
const SIGNATURE = "<div data-clear-signature></div>";

const pref = (k: string, d: boolean) => {
  try {
    const v = localStorage.getItem(k);
    return v === null ? d : v === "1";
  } catch {
    return d;
  }
};
const setPref = (k: string, v: boolean) => {
  try {
    localStorage.setItem(k, v ? "1" : "0");
  } catch {
    /* storage unavailable */
  }
};

const layoutPref = (): Layout => {
  try {
    const v = localStorage.getItem("clear.mail.layout") as Layout | null;
    return v && LAYOUTS.includes(v) ? v : "classic";
  } catch {
    return "classic";
  }
};

const typing = (el: EventTarget | null) =>
  el instanceof HTMLElement && (el.isContentEditable || ["INPUT", "TEXTAREA", "SELECT"].includes(el.tagName));

const uuid = () => (crypto.randomUUID ? crypto.randomUUID() : `${Date.now()}-${Math.random().toString(16).slice(2)}`);

type Toast = { text: string; undo?: () => void; action?: { label: string; run: () => void }; error?: boolean };

/** Clear Mail: classic three-pane layout (design 1a), Triaged inbox + docked day (1b), Today stream (1c). */
export function MailApp({ search, onSyncState }: { search: string; onSyncState: (s: SyncState) => void }) {
  const { t } = useTranslation();
  const [accounts, setAccounts] = useState<Account[] | null>(null);
  const [folders, setFolders] = useState<Folder[]>([]);
  const [flaggedCount, setFlaggedCount] = useState(0);
  const [outbox, setOutbox] = useState<OutboxItem[]>([]);
  const [current, setCurrent] = useState<FolderKey | null>(null);
  const [tab, setTab] = useState<Tab>("focused");
  const [filter, setFilter] = useState<Filter>("");
  const [messages, setMessages] = useState<MessageSummary[]>([]);
  const [limit, setLimit] = useState(PAGE);
  const [loadingList, setLoadingList] = useState(false);
  const [selected, setSelected] = useState<number[]>([]);
  // Phones show one pane at a time (mail.css, narrow screens): folders, the list, or the message.
  const [phoneFolders, setPhoneFolders] = useState(false);
  const [focus, setFocus] = useState<number | null>(null);
  const [detail, setDetail] = useState<MessageDetail | null>(null);
  const [thread, setThread] = useState<MessageSummary[]>([]);
  const [detailError, setDetailError] = useState<string | null>(null);
  const [loadingDetail, setLoadingDetail] = useState(false);
  const [draft, setDraft] = useState<DraftData | null>(null);
  const [setup, setSetup] = useState(false);
  // Closed on first run: stays closed; "Add account" in the folder pane opens it again.
  const [setupDismissed, setSetupDismissed] = useState(false);
  const [moving, setMoving] = useState<number[] | null>(null);
  const [toast, setToast] = useState<Toast | null>(null);
  const [focusedInbox, setFocusedInbox] = useState(() => pref("clear.mail.focusedInbox", true));
  const [ribbonCollapsed, setRibbonCollapsed] = useState(() => pref("clear.mail.ribbonCollapsed", false));
  const [quickSteps, setQuickSteps] = useState<QuickStep[]>([]);
  const [managingSteps, setManagingSteps] = useState(false);
  const [searchFolders, setSearchFolders] = useState<SearchFolder[]>([]);
  const [sweeping, setSweeping] = useState<MessageSummary | null>(null);
  const [layout, setLayout] = useState<Layout>(layoutPref);
  const [triaged, setTriaged] = useState<Triaged[]>([]);

  // ── data loading ─────────────────────────────────────────────────────────
  const inboxKey = (fs: Folder[]): FolderKey | null => {
    const inbox = fs.find((x) => x.role === "inbox");
    return inbox ? { kind: "folder", id: inbox.id } : null;
  };

  const loadAccounts = useCallback(async () => {
    const [a, f, fl, ob] = await Promise.all([mail.accounts(), mail.folders(), mail.flagged(0, 500), mail.outbox()]);
    setAccounts(a);
    setFolders(f);
    setFlaggedCount(fl.length);
    setOutbox(ob);
    setCurrent((c) => c ?? inboxKey(f));
    void steps.list().then(setQuickSteps).catch(() => undefined);
    void steps.searchFolders().then(setSearchFolders).catch(() => undefined);
  }, []);

  const currentFolder = current?.kind === "folder" ? folders.find((f) => f.id === current.id) : undefined;
  // 1b / 1c replace the inbox list; other folders, search and filters keep the classic list.
  const special = layout !== "classic" && currentFolder?.role === "inbox" && filter === "" ? layout : null;
  const showTabs = !special && focusedInbox && currentFolder?.role === "inbox" && filter === "";

  const loadList = useCallback(async () => {
    if (!current || current.kind === "outbox") return setMessages([]);
    setLoadingList(true);
    try {
      if (current.kind === "search") setMessages(await mail.search(current.query));
      else if (current.kind === "flagged") setMessages(await mail.flagged(0, limit));
      else if (current.kind === "searchFolder") setMessages(await steps.searchFolderMessages(current.id));
      else if (special === "triaged") {
        const items = triageOrder(await mail.triage(300));
        setTriaged(items);
        setMessages(items.map((i) => i.summary));
      } else if (special === "today") {
        const midnight = new Date();
        midnight.setHours(0, 0, 0, 0);
        const list = await mail.messages(current.id, null, "", 0, 300);
        const from = midnight.getTime() / 1000;
        // Today's mail, plus anything from the last week still unread (shown as "Earlier").
        setMessages(list.filter((m) => m.date >= from || (!m.seen && !m.isBulk && m.date >= from - 7 * 86_400)).sort((a, b) => a.date - b.date));
      } else setMessages(await mail.messages(current.id, showTabs ? tab === "focused" : null, filter, 0, limit));
    } finally {
      setLoadingList(false);
    }
  }, [current, tab, filter, limit, showTabs, special]);

  useEffect(() => void loadAccounts(), [loadAccounts]);
  useEffect(() => void loadList(), [loadList]);

  // Engine events → refresh (debounced so a big sync doesn't thrash the UI).
  useEffect(() => {
    let timer: number | undefined;
    const offChanged = onMailChanged((kind) => {
      if (kind === "sent") setToast({ text: t("mail.toast.sent") });
      if (kind === "outbox-error")
        setToast({ text: t("mail.toast.outboxError"), error: true, action: { label: t("mail.folders.outbox"), run: () => setCurrent({ kind: "outbox" }) } });
      window.clearTimeout(timer);
      timer = window.setTimeout(() => {
        void loadAccounts();
        void loadList();
      }, 400);
    });
    const offNew = onNewMail((a) => setToast({ text: t("mail.toast.newMail", { from: a.from, subject: a.subject }) }));
    return () => {
      offChanged();
      offNew();
    };
  }, [loadAccounts, loadList, t]);

  // Requests from other apps: "Email" from Contacts, a task's source email.
  useEffect(() => {
    const handle = () => {
      const c = take("compose");
      if (c) compose({ to: c.to });
      const o = take("open-message");
      if (o) {
        setSelected([o.id]);
        setFocus(o.id);
      }
    };
    if (accounts) handle();
    return onIntent(handle);
  }, [accounts]); // eslint-disable-line react-hooks/exhaustive-deps

  // Top-bar search.
  useEffect(() => {
    if (search.trim()) setCurrent({ kind: "search", query: search.trim() });
    else setCurrent((c) => (c?.kind === "search" ? inboxKey(folders) : c));
  }, [search]); // eslint-disable-line react-hooks/exhaustive-deps

  // Sync indicator in the top bar.
  useEffect(() => {
    const offline = typeof navigator !== "undefined" && !navigator.onLine;
    onSyncState(offline ? "offline" : accounts?.some((a) => a.status === "syncing") ? "syncing" : "synced");
  }, [accounts, onSyncState]);

  // Open the focused message.
  useEffect(() => {
    if (focus == null) return setDetail(null);
    let stale = false;
    setLoadingDetail(true);
    setDetailError(null);
    mail
      .message(focus)
      .then(async (d) => {
        if (stale) return;
        setDetail(d);
        setThread(d.summary.threadCount > 1 ? await mail.thread(d.summary.accountId, d.summary.threadId) : []);
        if (!d.summary.seen) {
          setMessages((ms) => ms.map((m) => (m.id === d.summary.id ? { ...m, seen: true } : m)));
          void mail.setFlags([d.summary.id], true).catch(() => {});
        }
      })
      .catch((e) => !stale && (setDetail(null), setDetailError(String(e))))
      .finally(() => !stale && setLoadingDetail(false));
    return () => {
      stale = true;
    };
  }, [focus]);

  // ── selection ────────────────────────────────────────────────────────────
  const openDraft = async (id: number) => {
    try {
      setDraft(await mail.draftFromMessage(id));
    } catch (e) {
      setToast({ text: String(e), error: true });
    }
  };

  const select = (id: number, mod: { toggle: boolean; range: boolean }) => {
    if (mod.toggle) {
      setSelected((s) => (s.includes(id) ? s.filter((x) => x !== id) : [...s, id]));
      return;
    }
    if (mod.range && focus != null) {
      const a = messages.findIndex((m) => m.id === focus);
      const b = messages.findIndex((m) => m.id === id);
      const [lo, hi] = a < b ? [a, b] : [b, a];
      setSelected(messages.slice(lo, hi + 1).map((m) => m.id));
      return;
    }
    setSelected([id]);
    if (currentFolder?.role === "drafts") return void openDraft(id);
    setFocus(id);
  };

  // ── actions ──────────────────────────────────────────────────────────────
  const run = async (p: Promise<unknown>) => {
    try {
      await p;
    } catch (e) {
      setToast({ text: String(e), error: true });
    }
  };

  const advance = (removed: number[]) => {
    const i = messages.findIndex((m) => removed.includes(m.id));
    const rest = messages.filter((m) => !removed.includes(m.id));
    const n = rest[Math.min(Math.max(i, 0), rest.length - 1)];
    setMessages(rest);
    setSelected(n ? [n.id] : []);
    setFocus(n ? n.id : null);
  };

  const act = (a: MailAction | "read", ids = selected, until?: number) => {
    if (!ids.length) return;
    const list = messages.filter((m) => ids.includes(m.id));
    const patch = (fn: (m: MessageSummary) => MessageSummary) => {
      setMessages((ms) => ms.map((m) => (ids.includes(m.id) ? fn(m) : m)));
      setDetail((d) => (d && ids.includes(d.summary.id) ? { ...d, summary: fn(d.summary) } : d));
    };
    switch (a) {
      case "flag": {
        const v = !(list.length ? list : detail ? [detail.summary] : []).every((m) => m.flagged);
        patch((m) => ({ ...m, flagged: v }));
        return void run(mail.setFlags(ids, undefined, v));
      }
      case "pin": {
        const v = !(list.length ? list : detail ? [detail.summary] : []).every((m) => m.pinned);
        patch((m) => ({ ...m, pinned: v }));
        return void run(mail.pin(ids, v).then(loadList));
      }
      case "read":
        patch((m) => ({ ...m, seen: true }));
        return void run(mail.setFlags(ids, true));
      case "unread":
        patch((m) => ({ ...m, seen: false }));
        if (ids.length === 1) setFocus(null);
        return void run(mail.setFlags(ids, false));
      case "move":
        return setMoving(ids);
      case "task":
        return void run(Promise.all(ids.map((i) => taskApi.fromMessage(i))).then(() => setToast({ text: t("tasks.created") })));
      case "snooze":
        advance(ids);
        setToast({ text: t("mail.toast.snoozed", { when: new Date((until ?? 0) * 1000).toLocaleString("en-GB", { weekday: "short", hour: "2-digit", minute: "2-digit" }) }) });
        return void run(mail.snooze(ids, until ?? null));
      case "unsnooze":
        return void run(mail.snooze(ids, null).then(loadList));
      default: {
        const role = a === "notJunk" ? "inbox" : a;
        advance(ids);
        setToast({ text: t(`mail.toast.${a}`, { count: ids.length }) });
        void run(mail.move(ids, role));
      }
    }
  };

  // Right-click menu on the list, and a reply asked from it (waits until that message is open).
  const [ctx, setCtx] = useState<{ x: number; y: number; ids: number[] } | null>(null);
  const closeCtx = useCallback(() => setCtx(null), []);
  const [pendingReply, setPendingReply] = useState<{ id: number; kind: ReplyKind } | null>(null);
  useEffect(() => {
    if (!pendingReply) return;
    if (detail?.summary.id === pendingReply.id) {
      setPendingReply(null);
      void reply(pendingReply.kind);
    } else if (focus !== pendingReply.id) {
      setSelected([pendingReply.id]);
      setFocus(pendingReply.id);
    }
  }, [pendingReply, detail, focus]); // eslint-disable-line react-hooks/exhaustive-deps

  const moveTo = (folder: Folder, ids: number[]) => {
    setMoving(null);
    if (current?.kind === "folder" && current.id === folder.id) return;
    advance(ids);
    setToast({ text: t("mail.toast.moved", { count: ids.length, folder: folder.role ? t(`mail.folders.${folder.role}`) : folder.name }) });
    void run(mail.move(ids, null, folder.id));
  };

  // ── compose ──────────────────────────────────────────────────────────────
  const compose = (d?: Partial<DraftData>) => {
    const acc = accounts?.find((a) => a.id === (detail?.summary.accountId ?? currentFolder?.accountId)) ?? accounts?.[0];
    if (!acc) return setSetup(true);
    setDraft({
      id: uuid(),
      accountId: acc.id,
      to: [],
      cc: [],
      bcc: [],
      subject: "",
      html: `<br>${SIGNATURE}`,
      inReplyTo: null,
      references: [],
      replyToMessage: null,
      attachments: [],
      ...d,
    });
  };

  const reply = async (kind: ReplyKind, lead?: string) => {
    if (!detail) return;
    const s = detail.summary;
    const me = accounts?.find((a) => a.id === s.accountId);
    const mine = (e: string) => !!me && e.toLowerCase() === me.email.toLowerCase();
    const original = detail.html ?? (detail.text ? textToHtml(detail.text) : "");
    const when = absoluteTime(s.date);
    if (kind === "forward") {
      const header =
        `<p>---------- ${escapeHtml(t("mail.compose.forwarded"))} ----------<br>` +
        `${t("mail.compose.from")}: ${escapeHtml(addrToString([s.from]))}<br>` +
        `${t("mail.compose.date")}: ${escapeHtml(when)}<br>` +
        `${t("mail.compose.subject")}: ${escapeHtml(s.subject)}<br>` +
        `${t("mail.compose.to")}: ${escapeHtml(addrToString(detail.to))}</p>`;
      let files: string[] = [];
      if (live && detail.attachments.length) {
        try {
          files = await mail.attachmentsToTemp(s.id, detail.attachments.map((a) => a.index));
        } catch (e) {
          setToast({ text: String(e), error: true });
        }
      }
      compose({ accountId: s.accountId, subject: prefixSubject("Fwd", s.subject), html: `<br>${SIGNATURE}<br>${header}${original}`, attachments: files });
      return;
    }
    const replyTo = detail.replyTo.length ? detail.replyTo : [s.from];
    const to = kind === "replyAll" ? [...replyTo, ...detail.to.filter((a) => !mine(a.email) && !replyTo.some((r) => r.email === a.email))] : replyTo;
    const cc = kind === "replyAll" ? detail.cc.filter((a) => !mine(a.email)) : [];
    const quote = `${lead ? `<div>${escapeHtml(lead)}</div>` : ""}<br>${SIGNATURE}<br><div>${escapeHtml(t("mail.compose.wrote", { when, name: s.from.name || s.from.email }))}</div><blockquote>${original}</blockquote>`;
    compose({
      accountId: s.accountId,
      to,
      cc,
      subject: prefixSubject("Re", s.subject),
      html: quote,
      inReplyTo: detail.messageId || null,
      references: [...detail.references, ...(detail.messageId ? [detail.messageId] : [])],
      replyToMessage: s.id,
    });
  };

  const restore = (m: Outgoing) =>
    setDraft({
      id: m.draftId ?? uuid(),
      accountId: m.accountId,
      to: m.to,
      cc: m.cc,
      bcc: m.bcc,
      subject: m.subject,
      html: m.html,
      inReplyTo: m.inReplyTo,
      references: m.references,
      replyToMessage: m.replyToMessage,
      attachments: m.attachments.map((a) => a.path),
    });

  const send = async (msg: Outgoing, sendAt?: number) => {
    try {
      const id = await mail.queue(msg, sendAt ? { sendAt } : { delay: UNDO_SECONDS });
      setDraft(null);
      const undo = async () => {
        setToast(null);
        const back = await mail.unqueue(id);
        if (back) restore(back);
        else setToast({ text: t("mail.toast.alreadySent") });
      };
      setToast(
        sendAt
          ? {
              text: t("mail.toast.scheduled", {
                when: new Date(sendAt * 1000).toLocaleString("en-GB", { weekday: "short", day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" }),
              }),
              undo,
            }
          : { text: t("mail.toast.sendingIn", { n: UNDO_SECONDS }), undo },
      );
    } catch (e) {
      setToast({ text: `${t("mail.toast.sendFailed")} ${String(e)}`, error: true });
    }
  };

  const closeCompose = (mode: "keep" | "discard") => {
    if (mode === "discard" && draft) void mail.deleteDraft(draft.id, draft.accountId).catch(() => {});
    setDraft(null);
  };

  useEffect(() => {
    if (!toast) return;
    const id = window.setTimeout(() => setToast(null), toast.undo ? (UNDO_SECONDS + 1) * 1000 : toast.error ? 8000 : 3500);
    return () => window.clearTimeout(id);
  }, [toast]);

  // ── keyboard (Outlook-compatible defaults; full remapping arrives with the shortcut engine) ──
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const mod = e.ctrlKey || e.metaKey;
      const k = e.key.toLowerCase();
      if (mod && k === "n") return e.preventDefault(), compose();
      if (e.key === "F9") return e.preventDefault(), void run(mail.sync());
      if (draft || setup || moving || typing(e.target)) return;
      const i = messages.findIndex((m) => m.id === focus);
      const go = (n: MessageSummary | undefined) => n && (setSelected([n.id]), setFocus(n.id));
      if (e.key === "ArrowDown" || k === "j") return e.preventDefault(), go(messages[i + 1]);
      if (e.key === "ArrowUp" || k === "k") return e.preventDefault(), i > 0 && go(messages[i - 1]);
      if (mod && k === "a") return e.preventDefault(), setSelected(messages.map((m) => m.id));
      if (!selected.length) return;
      if (mod && e.shiftKey && k === "v") return e.preventDefault(), setMoving(selected);
      if (mod && e.shiftKey && k === "r") return e.preventDefault(), void reply("replyAll");
      if (mod && k === "r") return e.preventDefault(), void reply("reply");
      if (mod && k === "f") return e.preventDefault(), void reply("forward");
      if (mod && k === "q") return e.preventDefault(), act("read");
      if (mod && k === "u") return e.preventDefault(), act("unread");
      if (e.key === "Delete") return e.preventDefault(), act("trash");
      if (e.key === "Insert") return e.preventDefault(), act("flag");
      if (e.key === "Backspace" && !mod) return e.preventDefault(), act("archive");
      if (e.key === "Escape" && selected.length > 1) return setSelected(focus ? [focus] : []);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });

  const listTitle = useMemo(() => {
    if (current?.kind === "search") return t("mail.searchResults", { query: current.query });
    if (current?.kind === "flagged") return t("mail.folders.flagged");
    if (current?.kind === "searchFolder") return current.name;
    return currentFolder ? (currentFolder.role ? t(`mail.folders.${currentFolder.role}`, { defaultValue: currentFolder.name }) : currentFolder.name) : "";
  }, [current, currentFolder, t]);

  if (accounts === null) return <div className="rk-placeholder" />;

  const movingAccount = moving?.length ? (messages.find((m) => m.id === moving[0])?.accountId ?? detail?.summary.accountId) : undefined;

  return (
    <div className="mk-root">
    <MailRibbon
      selection={messages.filter((m) => selected.includes(m.id))}
      canReply={!!detail && selected.length <= 1}
      focusedInbox={focusedInbox}
      layout={layout}
      onLayout={(l) => {
        setLayout(l);
        setSelected([]);
        setFocus(null);
        try {
          localStorage.setItem("clear.mail.layout", l);
        } catch {
          /* storage unavailable */
        }
      }}
      collapsed={ribbonCollapsed}
      onCompose={() => compose()}
      onNewEvent={() => request({ kind: "meet", attendees: [] })}
      onAction={(a, until) => act(a, selected, until)}
      onReply={(k) => void reply(k)}
      onSync={() => void run(mail.sync())}
      onFocusedInbox={(v) => {
        setFocusedInbox(v);
        setPref("clear.mail.focusedInbox", v);
      }}
      onCollapsed={(v) => {
        setRibbonCollapsed(v);
        setPref("clear.mail.ribbonCollapsed", v);
      }}
      onCategorized={() => void loadList()}
      quickSteps={quickSteps}
      onQuickStep={(s) => {
        const ids = selected;
        if (s.actions.some((a) => ["move", "archive", "delete", "junk"].includes(a.kind))) advance(ids);
        setToast({ text: t("mail.steps.ran", { name: s.name, count: ids.length }) });
        void run(steps.run(s.id, ids).then(loadList));
      }}
      onManageSteps={() => setManagingSteps(true)}
      onSweep={() => {
        const m = messages.find((x) => x.id === selected[0]);
        if (m) setSweeping(m);
      }}
      onIgnore={() => {
        const id = selected[0];
        if (id == null) return;
        const thread = messages.find((x) => x.id === id)?.threadId;
        advance(messages.filter((x) => x.id === id || (thread && x.threadId === thread)).map((x) => x.id));
        void run(
          steps.ignore(id).then((n) =>
            setToast({ text: t("mail.ignore.done", { count: n }), action: { label: t("mail.ignore.undo"), run: () => void run(steps.unignore(id)) } }),
          ),
        );
      }}
    />
    <div className="mk-app" data-pane={draft || selected.length > 0 ? "read" : phoneFolders ? "folders" : "list"}>
      <div className="mk-phone-bar">
        {draft || selected.length > 0 ? (
          <button
            type="button"
            className="rk-icon-btn"
            aria-label={t("mail.phone.back")}
            onClick={() => {
              if (draft) return closeCompose("keep");
              setSelected([]);
              setFocus(null);
            }}
          >
            <i className="ph ph-arrow-left" />
          </button>
        ) : (
          <button type="button" className="rk-icon-btn" aria-label={t("mail.phone.folders")} aria-pressed={phoneFolders} onClick={() => setPhoneFolders((v) => !v)}>
            <i className="ph ph-list" />
          </button>
        )}
        <span className="mk-phone-title">{draft ? t("mail.phone.compose") : listTitle}</span>
        {!draft && (
          <button type="button" className="rk-icon-btn" aria-label={t("mail.phone.compose")} onClick={() => compose()}>
            <i className="ph ph-pencil-simple-line" />
          </button>
        )}
      </div>
      <FolderPane
        accounts={accounts}
        folders={folders}
        flaggedCount={flaggedCount}
        outboxCount={outbox.length}
        outboxFailed={outbox.some((o) => o.status === "failed")}
        current={current ?? { kind: "flagged" }}
        onSelect={(k) => {
          setCurrent(k);
          setPhoneFolders(false);
          setSelected([]);
          setFocus(null);
          setLimit(PAGE);
          setFilter("");
        }}
        onCompose={() => compose()}
        onAddAccount={() => setSetup(true)}
        searchFolders={searchFolders}
        searchQuery={current?.kind === "search" ? current.query : ""}
        onSaveSearchFolders={(list) => {
          setSearchFolders(list);
          void run(steps.saveSearchFolders(list));
        }}
        onDrop={(folder, ids, accountId) => {
          if (folder.accountId !== accountId) return setToast({ text: t("mail.toast.crossAccount"), error: true });
          moveTo(folder, ids);
        }}
      />
      {current?.kind === "outbox" ? (
        <OutboxView
          items={outbox}
          onRetry={(id) => void run(mail.outboxRetry(id))}
          onEdit={async (id) => {
            const m = await mail.unqueue(id);
            if (m) restore(m);
          }}
        />
      ) : special === "triaged" ? (
        <TriageList items={triaged} loading={loadingList} focus={focus} selected={selected} onSelect={select} />
      ) : special === "today" ? (
        <TodayStream messages={messages} focus={focus} selected={selected} loading={loadingList} onSelect={select} />
      ) : (
        <MessageList
          title={listTitle}
          messages={messages}
          selected={selected}
          focus={focus}
          tab={tab}
          showTabs={showTabs}
          filter={filter}
          loading={loadingList && messages.length === 0}
          onTab={(k) => {
            setTab(k);
            setSelected([]);
            setFocus(null);
          }}
          onFilter={setFilter}
          onSelect={select}
          onMore={() => messages.length >= limit && setLimit((l) => l + PAGE)}
          onToggleFlag={(m) => act("flag", [m.id])}
          onContextMenu={(m, x, y) => {
            // Right-click inside the selection acts on all of it; elsewhere it selects that row first.
            const ids = selected.includes(m.id) ? selected : [m.id];
            if (!selected.includes(m.id)) select(m.id, { toggle: false, range: false });
            setCtx({ x, y, ids });
          }}
        />
      )}
      {ctx && (
        <MessageMenu
          x={ctx.x}
          y={ctx.y}
          messages={messages.filter((m) => ctx.ids.includes(m.id))}
          inJunk={currentFolder?.role === "junk"}
          onAction={(a, until) => act(a, ctx.ids, until)}
          onReply={(k) => setPendingReply({ id: ctx.ids[0], kind: k })}
          onClose={closeCtx}
        />
      )}
      {draft ? (
        <Compose key={draft.id} draft={draft} accounts={accounts} onClose={closeCompose} onSend={(m, at) => void send(m, at)} />
      ) : selected.length > 1 ? (
        <BulkPane count={selected.length} onAction={(a, until) => act(a, selected, until)} onClear={() => setSelected(focus ? [focus] : [])} />
      ) : (
        <ReadingPane
          detail={detail}
          thread={thread}
          accounts={accounts}
          loading={loadingDetail}
          error={detailError}
          onReply={(k) => void reply(k)}
          onAction={(a, until) => detail && act(a, [detail.summary.id], until)}
          onSelect={(id) => {
            setSelected([id]);
            setFocus(id);
          }}
          bubbles={special === "today"}
          banner={(() => {
            const item = special === "triaged" && detail ? triaged.find((x) => x.summary.id === detail.summary.id) : undefined;
            return item ? <DecisionBanner item={item} onReply={(lead) => void reply("reply", lead)} /> : null;
          })()}
        />
      )}
      {layout === "triaged" && <DayPane people={participants(detail, accounts)} subject={detail?.summary.subject ?? ""} />}
      {layout === "today" && <PeoplePanel detail={detail} accounts={accounts} />}

      {managingSteps && (
        <QuickStepsDialog
          onClose={(changed) => {
            setManagingSteps(false);
            if (changed) void steps.list().then(setQuickSteps);
          }}
        />
      )}
      {sweeping && (
        <SweepDialog
          message={sweeping}
          folders={folders}
          onClose={() => setSweeping(null)}
          onDone={(n) => {
            setSweeping(null);
            setToast({ text: t("mail.sweep.done", { count: n }) });
            void loadList();
          }}
        />
      )}
      {moving && movingAccount && (
        <MoveDialog
          accounts={accounts}
          folders={folders}
          accountId={movingAccount}
          onClose={() => setMoving(null)}
          onPick={(fid) => {
            const f = folders.find((x) => x.id === fid);
            if (f) moveTo(f, moving);
          }}
        />
      )}

      {(setup || (accounts.length === 0 && !setupDismissed)) && (
        <AccountSetup
          onClose={() => {
            setSetup(false);
            setSetupDismissed(true);
          }}
          onAdded={() => {
            setSetup(false);
            void loadAccounts();
          }}
        />
      )}

      {toast && (
        <div className="mk-toast" data-error={toast.error} role="status">
          <span>{toast.text}</span>
          {toast.undo && (
            <button type="button" className="btn btn-ghost" onClick={toast.undo}>
              {t("mail.toast.undo")}
            </button>
          )}
          {toast.action && (
            <button
              type="button"
              className="btn btn-ghost"
              onClick={() => {
                toast.action!.run();
                setToast(null);
              }}
            >
              {toast.action.label}
            </button>
          )}
        </div>
      )}

      {!live && <div className="mk-demo-badge">{t("mail.demo")}</div>}
    </div>
    </div>
  );
}
