import { useEffect, useRef, useState, type KeyboardEvent } from "react";
import { useTranslation } from "react-i18next";
import { open } from "@tauri-apps/plugin-dialog";
import { live, mail, type Account, type Address, type DraftData, type Outgoing } from "./api";
import { displayName, escapeHtml, fileIcon } from "./format";
import { useComposeSecurity } from "./security";
import { TemplatesMenu, type Template } from "./templates";
import { VotingMenu } from "./voting";
import { directory, SUGGESTION_ICON, type Suggestion } from "../people/directory";
import { cal } from "../calendar/api";
import { assistant, type AssistantMode } from "../tools/AssistantSettings";

const LANGS = ["English", "Romanian", "French", "German", "Spanish", "Italian", "Hungarian"];

/** A compose draft. `html` may contain <div data-clear-signature></div>, filled with the account's signature. */
export type Draft = DraftData;

const SIG = "data-clear-signature";

/** Send later presets: tomorrow 08:00 and next Monday 08:00. */
function laterPresets(): { key: string; at: Date }[] {
  const at = (days: number, h: number) => {
    const d = new Date();
    d.setDate(d.getDate() + days);
    d.setHours(h, 0, 0, 0);
    return d;
  };
  const toMonday = (8 - new Date().getDay()) % 7 || 7;
  return [
    { key: "tomorrow", at: at(1, 8) },
    { key: "monday", at: at(toMonday, 8) },
  ];
}

const EMAIL = /^[^\s@<>]+@[^\s@<>]+\.[^\s@<>]+$/;

function parseAddress(s: string): Address | null {
  const m = /^\s*"?([^"<]*?)"?\s*<([^>]+)>\s*$/.exec(s);
  const a = m ? { name: m[1].trim(), email: m[2].trim() } : { name: "", email: s.trim() };
  return EMAIL.test(a.email) ? a : null;
}

function Recipients({ label, value, onChange, autoFocus }: { label: string; value: Address[]; onChange: (v: Address[]) => void; autoFocus?: boolean }) {
  const { t } = useTranslation();
  const [text, setText] = useState("");
  const [sugg, setSugg] = useState<Suggestion[]>([]);
  const [hi, setHi] = useState(0);

  useEffect(() => {
    if (text.trim().length < 1) return setSugg([]);
    let stale = false;
    void directory
      .suggest(text.trim())
      .then((c) => !stale && (setSugg(c.filter((x) => x.kind === "list" || !value.some((v) => v.email === x.email))), setHi(0)))
      .catch(() => undefined);
    return () => {
      stale = true;
    };
  }, [text, value]);

  // A distribution list expands into its members (like Outlook's "+" expand), without duplicates.
  const pick = (s: Suggestion) => {
    const add = s.kind === "list" ? s.members : [{ name: s.name, email: s.email }];
    onChange([...value, ...add.filter((a) => !value.some((v) => v.email.toLowerCase() === a.email.toLowerCase()))]);
    setText("");
    setSugg([]);
  };

  const commit = (s = text) => {
    const parts = s.split(/[,;]/).map((p) => p.trim()).filter(Boolean);
    const add = parts.map(parseAddress).filter((a): a is Address => !!a);
    if (add.length) onChange([...value, ...add]);
    const bad = parts.filter((p) => !parseAddress(p));
    setText(bad.join(", "));
    setSugg([]);
  };

  const onKey = (e: KeyboardEvent<HTMLInputElement>) => {
    if (sugg.length && (e.key === "ArrowDown" || e.key === "ArrowUp")) {
      e.preventDefault();
      setHi((h) => (h + (e.key === "ArrowDown" ? 1 : -1) + sugg.length) % sugg.length);
    } else if ((e.key === "Enter" || e.key === "Tab") && sugg.length) {
      e.preventDefault();
      pick(sugg[hi]);
    } else if (e.key === "Enter" || e.key === "," || e.key === ";") {
      if (text.trim()) {
        e.preventDefault();
        commit();
      }
    } else if (e.key === "Backspace" && !text && value.length) {
      onChange(value.slice(0, -1));
    }
  };

  return (
    <div className="mk-c-row">
      <span className="mk-c-label">{label}</span>
      <div className="mk-c-chips">
        {value.map((a, i) => (
          <span key={a.email + i} className="mk-chip" title={a.email}>
            <i className="ph ph-user" />
            {displayName(a)}
            <button type="button" aria-label="remove" onClick={() => onChange(value.filter((_, j) => j !== i))}>
              <i className="ph ph-x" />
            </button>
          </span>
        ))}
        <input
          className="mk-c-input"
          value={text}
          autoFocus={autoFocus}
          onChange={(e) => setText(e.target.value)}
          onKeyDown={onKey}
          onBlur={() => setTimeout(() => text.trim() && commit(), 150)}
          onPaste={(e) => {
            const p = e.clipboardData.getData("text");
            if (/[,;\n]/.test(p)) {
              e.preventDefault();
              commit(text + p.replace(/\n/g, ","));
            }
          }}
        />
        {sugg.length > 0 && (
          <div className="mk-menu mk-sugg">
            {sugg.map((c, i) => (
              <button
                key={c.kind + (c.email || c.name)}
                type="button"
                aria-selected={i === hi}
                onMouseDown={(e) => {
                  e.preventDefault();
                  pick(c);
                }}
              >
                <i className={`ph ${SUGGESTION_ICON[c.kind]}`} />
                <span>{c.name || c.email}</span>
                <span className="mk-sugg-mail">{c.kind === "list" ? t("mail.compose.listMembers", { count: c.members.length }) : c.email}</span>
              </button>
            ))}
          </div>
        )}
      </div>
    </div>
  );
}

const FMT: [string, string, string][] = [
  ["ph-text-b", "bold", "mail.compose.bold"],
  ["ph-text-italic", "italic", "mail.compose.italic"],
  ["ph-text-underline", "underline", "mail.compose.underline"],
  ["ph-text-strikethrough", "strikeThrough", "mail.compose.strike"],
  ["ph-list-bullets", "insertUnorderedList", "mail.compose.bullets"],
  ["ph-list-numbers", "insertOrderedList", "mail.compose.numbers"],
  ["ph-text-indent", "indent", "mail.compose.indent"],
  ["ph-text-outdent", "outdent", "mail.compose.outdent"],
  ["ph-link", "createLink", "mail.compose.link"],
  ["ph-text-t-slash", "removeFormat", "mail.compose.clear"],
];

/** Compose (Mail 5c). */
export function Compose({
  draft,
  accounts,
  onClose,
  onSend,
}: {
  draft: Draft;
  accounts: Account[];
  onClose: (mode: "keep" | "discard") => void;
  onSend: (msg: Outgoing, sendAt?: number) => void;
}) {
  const { t } = useTranslation();
  const [accountId, setAccountId] = useState(draft.accountId);
  const [to, setTo] = useState(draft.to);
  const [cc, setCc] = useState(draft.cc);
  const [bcc, setBcc] = useState(draft.bcc);
  const [showCc, setShowCc] = useState(draft.cc.length > 0);
  const [subject, setSubject] = useState(draft.subject);
  const [files, setFiles] = useState<string[]>(draft.attachments ?? []);
  const [important, setImportant] = useState(false);
  const [votes, setVotes] = useState<string[]>([]);
  const [voteMenu, setVoteMenu] = useState(false);
  useEffect(() => {
    if (!voteMenu) return;
    const close = () => setVoteMenu(false);
    window.addEventListener("mousedown", close);
    return () => window.removeEventListener("mousedown", close);
  }, [voteMenu]);
  const [receipt, setReceipt] = useState(false);
  const [max, setMax] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const body = useRef<HTMLDivElement>(null);
  const [aiMenu, setAiMenu] = useState(false);
  const [tplMenu, setTplMenu] = useState(false);
  const [aiBusy, setAiBusy] = useState(false);
  const [aiUndo, setAiUndo] = useState<string | null>(null);
  const aiRange = useRef<Range | null>(null);

  // Writing assistant: the selected text (or the whole message) → the chosen model → back in place.
  const saveSelection = () => {
    const sel = window.getSelection();
    const r = sel && sel.rangeCount ? sel.getRangeAt(0) : null;
    aiRange.current = r && !r.collapsed && body.current?.contains(r.commonAncestorContainer) ? r.cloneRange() : null;
  };
  const runAi = async (mode: AssistantMode, lang = "") => {
    setAiMenu(false);
    const el = body.current;
    if (!el) return;
    const cfg = await assistant.get();
    if (!cfg.provider) return setError(t("assistant.off"));
    const range = aiRange.current;
    const text = range ? range.toString() : el.innerText;
    if (!text.trim()) return;
    setAiBusy(true);
    setError(null);
    const before = el.innerHTML;
    try {
      const out = await assistant.run(mode, text, lang);
      const html = out
        .split(/\n{2,}/)
        .map((p) => `<p>${escapeHtml(p).replace(/\n/g, "<br>")}</p>`)
        .join("");
      if (range) {
        const sel = window.getSelection();
        sel?.removeAllRanges();
        sel?.addRange(range);
        document.execCommand("insertHTML", false, html);
      } else {
        el.innerHTML = html;
      }
      setAiUndo(before);
      changed();
    } catch (e) {
      setError(String(e));
    } finally {
      setAiBusy(false);
    }
  };

  // Templates: fill an empty subject, add missing recipients and attachments, insert the text.
  useEffect(() => {
    if (!tplMenu) return;
    const close = () => setTplMenu(false);
    window.addEventListener("mousedown", close);
    return () => window.removeEventListener("mousedown", close);
  }, [tplMenu]);
  const insertTemplate = (tp: Template) => {
    if (!subject.trim()) setSubject(tp.subject);
    const add = (cur: Address[], more: Address[]) => [...cur, ...more.filter((m) => !cur.some((c) => c.email.toLowerCase() === m.email.toLowerCase()))];
    if (tp.to.length) setTo((c) => add(c, tp.to));
    if (tp.cc.length) {
      setCc((c) => add(c, tp.cc));
      setShowCc(true);
    }
    if (tp.attachments.length) setFiles((f) => [...f, ...tp.attachments.filter((a) => !f.includes(a))]);
    const el = body.current;
    if (el) {
      el.focus();
      const sel = window.getSelection();
      if (!sel || !sel.rangeCount || !el.contains(sel.getRangeAt(0).commonAncestorContainer)) {
        const r = document.createRange();
        r.setStart(el, 0);
        r.collapse(true);
        sel?.removeAllRanges();
        sel?.addRange(r);
      }
      document.execCommand("insertHTML", false, tp.html);
    }
    changed();
  };

  // Free times from my calendar (and the recipients' where known), next working days → into the text.
  const insertFreeTimes = async () => {
    const emails = [...to, ...cc].map((a) => a.email).filter(Boolean);
    const slots: Date[] = [];
    const day = new Date();
    day.setHours(0, 0, 0, 0);
    for (let i = 0; i < 10 && slots.length < 6; i++) {
      day.setDate(day.getDate() + (i === 0 ? 0 : 1));
      if (day.getDay() === 0 || day.getDay() === 6) continue;
      const found = await cal.suggest(emails, Math.floor(day.getTime() / 1000), 30);
      slots.push(...found.slice(0, 2).map((s) => new Date(s * 1000)));
    }
    const fmt = (d: Date) =>
      `${d.toLocaleDateString("en-GB", { weekday: "short", day: "numeric", month: "short" })}, ${d.toLocaleTimeString("en-GB", { hour: "2-digit", minute: "2-digit" })}–${new Date(d.getTime() + 1800_000).toLocaleTimeString("en-GB", { hour: "2-digit", minute: "2-digit" })}`;
    const html = slots.length
      ? `<p>${escapeHtml(t("mail.compose.freeTimesIntro"))}</p><ul>${slots.map((s) => `<li>${escapeHtml(fmt(s))}</li>`).join("")}</ul>`
      : `<p>${escapeHtml(t("mail.compose.freeTimesNone"))}</p>`;
    body.current?.focus();
    document.execCommand("insertHTML", false, html);
  };
  const [saved, setSaved] = useState<"" | "saving" | "saved" | "local">("");
  const [savedAt, setSavedAt] = useState<Date | null>(null);
  const [laterOpen, setLaterOpen] = useState(false);
  const [custom, setCustom] = useState("");
  const dirty = useRef(false);
  const timer = useRef<number | undefined>(undefined);
  const sec = useComposeSecurity(accountId, [...to, ...cc, ...bcc].map((a) => a.email));
  const secKind = t(`security.kind.${sec.method}`);

  // Signature: fill the placeholder for the selected account; swap it when "From" changes.
  useEffect(() => {
    let stale = false;
    void mail.signature(accountId).then((sig) => {
      const el = body.current?.querySelector(`[${SIG}]`);
      if (!stale && el) el.innerHTML = sig ? `<br>${sig}` : "";
    });
    return () => {
      stale = true;
    };
  }, [accountId]);

  const snapshot = (): DraftData => ({
    id: draft.id,
    accountId,
    to,
    cc,
    bcc,
    subject,
    html: body.current?.innerHTML ?? "",
    inReplyTo: draft.inReplyTo,
    references: draft.references,
    replyToMessage: draft.replyToMessage,
    attachments: files,
  });

  const saveNow = async () => {
    if (!dirty.current) return;
    dirty.current = false;
    setSaved("saving");
    try {
      await mail.saveDraft(snapshot());
      setSaved("saved");
    } catch {
      setSaved("local"); // kept on this device; uploaded by the next save that reaches the server
    }
    setSavedAt(new Date());
  };

  // Auto-save 2 s after the last change.
  const changed = () => {
    dirty.current = true;
    window.clearTimeout(timer.current);
    timer.current = window.setTimeout(() => void saveNow(), 2000);
  };
  const first = useRef(true);
  useEffect(() => {
    if (first.current) {
      first.current = false;
      return;
    }
    changed();
  }, [accountId, to, cc, bcc, subject, files]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => () => window.clearTimeout(timer.current), []);

  useEffect(() => {
    if (body.current) body.current.innerHTML = draft.html;
    // Replies focus the body, new mail focuses "To".
    if (draft.to.length && body.current) {
      body.current.focus();
      const r = document.createRange();
      r.setStart(body.current, 0);
      r.collapse(true);
      getSelection()?.removeAllRanges();
      getSelection()?.addRange(r);
    }
  }, [draft]);

  const [link, setLink] = useState<{ range: Range; url: string } | null>(null);
  const [subjectWarned, setSubjectWarned] = useState(false);

  const exec = (cmd: string) => {
    body.current?.focus();
    if (cmd === "createLink") {
      const sel = getSelection();
      if (sel && sel.rangeCount && body.current?.contains(sel.anchorNode)) setLink({ range: sel.getRangeAt(0).cloneRange(), url: "https://" });
      return;
    }
    document.execCommand(cmd);
  };

  const applyLink = () => {
    if (!link) return;
    const url = link.url.trim();
    body.current?.focus();
    const sel = getSelection();
    sel?.removeAllRanges();
    sel?.addRange(link.range);
    if (/^(https?:\/\/.+|mailto:.+)/i.test(url)) {
      if (link.range.collapsed) document.execCommand("insertHTML", false, `<a href="${escapeHtml(url)}">${escapeHtml(url)}</a>`);
      else document.execCommand("createLink", false, url);
    }
    setLink(null);
  };

  const attach = async () => {
    if (!live) return;
    const picked = await open({ multiple: true, title: t("mail.compose.attach") });
    if (picked) setFiles((f) => [...f, ...(Array.isArray(picked) ? picked : [picked])]);
  };

  const send = (sendAt?: number) => {
    window.clearTimeout(timer.current);
    if (!to.length && !cc.length && !bcc.length) return setError(t("mail.compose.noRecipients"));
    const html = body.current?.innerHTML ?? "";
    const text = body.current?.innerText ?? "";
    if (!subject.trim() && !subjectWarned) {
      setSubjectWarned(true);
      return setError(t("mail.compose.noSubjectConfirm"));
    }
    if (sec.sign && !sec.has[sec.method]) {
      return setError(t(`security.compose.noOwn.${sec.method}`));
    }
    if (sec.encrypt && sec.unverified.length) {
      return setError(t("security.compose.unverifiedBlock", { list: sec.unverified.join(", ") }));
    }
    if (sec.encrypt && sec.missing.length) {
      return setError(t("security.compose.missingBlock", { list: sec.missing.join(", "), kind: secKind }));
    }
    onSend({
      accountId,
      to,
      cc,
      bcc,
      subject,
      html: `<div style="font-family:Inter,Arial,sans-serif;font-size:14px">${html}</div>`,
      text,
      inReplyTo: draft.inReplyTo,
      references: draft.references,
      attachments: files.map((path) => ({ path })),
      highImportance: important,
      readReceipt: receipt,
      replyToMessage: draft.replyToMessage,
      draftId: draft.id,
      security: sec.outgoing,
      voting: votes,
    }, sendAt);
  };

  const close = async () => {
    window.clearTimeout(timer.current);
    await saveNow();
    onClose("keep");
  };

  return (
    <div className={max ? "mk-compose-overlay" : "mk-compose-host"}>
      <div
        className="mk-compose"
        onKeyDown={(e) => {
          if ((e.ctrlKey || e.metaKey) && e.key === "Enter") {
            e.preventDefault();
            send();
          }
          if (e.key === "Escape" && max) setMax(false);
        }}
      >
        <div className="mk-c-title">
          <span className="mk-c-title-text">{subject || t("mail.compose.newMessage")}</span>
          <span className="mk-c-title-meta">
            {saved === "saving"
              ? t("mail.compose.saving")
              : saved && savedAt
                ? t(saved === "local" ? "mail.compose.savedLocal" : "mail.compose.saved", { time: savedAt.toLocaleTimeString("en-GB", { hour: "2-digit", minute: "2-digit" }) })
                : t("mail.compose.notSaved")}
          </span>
          <span className="mk-c-title-tools">
            <button type="button" className="mk-icon" title={max ? t("mail.compose.restore") : t("mail.compose.maximize")} onClick={() => setMax((m) => !m)}>
              <i className={`ph ${max ? "ph-arrows-in-simple" : "ph-arrows-out-simple"}`} />
            </button>
            <button type="button" className="mk-icon" title={t("mail.compose.closeKeep")} onClick={() => void close()}>
              <i className="ph ph-x" />
            </button>
          </span>
        </div>

        <div className="mk-c-fields">
          <div className="mk-c-row">
            <span className="mk-c-label">{t("mail.compose.from")}</span>
            <select className="mk-c-select" value={accountId} onChange={(e) => setAccountId(e.target.value)}>
              {accounts.filter((a) => a.protocol !== "local").map((a) => (
                <option key={a.id} value={a.id}>
                  {a.displayName ? `${a.displayName} <${a.email}>` : a.email}
                </option>
              ))}
            </select>
            {!showCc && (
              <button type="button" className="mk-link" onClick={() => setShowCc(true)}>
                {t("mail.compose.ccBcc")}
              </button>
            )}
          </div>
          <Recipients label={t("mail.compose.to")} value={to} onChange={setTo} autoFocus={!draft.to.length} />
          {showCc && <Recipients label={t("mail.compose.cc")} value={cc} onChange={setCc} />}
          {showCc && <Recipients label={t("mail.compose.bcc")} value={bcc} onChange={setBcc} />}
          <div className="mk-c-row">
            <span className="mk-c-label">{t("mail.compose.subject")}</span>
            <input className="mk-c-input mk-c-subject" value={subject} onChange={(e) => setSubject(e.target.value)} />
            {important && <span className="tag tag-accent">{t("mail.compose.highImportance")}</span>}
          </div>
          {(sec.sign || sec.encrypt) && (
            <div className={sec.missing.length || sec.unverified.length ? "sec-compose sec-compose-warn" : "sec-compose"} role="status">
              <i className={`ph ${sec.encrypt ? "ph-lock-key" : "ph-seal-check"}`} />
              <span>
                {sec.unverified.length
                  ? t("security.compose.unverified", { list: sec.unverified.join(", ") })
                  : sec.missing.length
                  ? t("security.compose.missing", { list: sec.missing.join(", "), kind: secKind })
                  : sec.checking
                    ? t("security.compose.checking")
                    : sec.auto
                      ? t("security.compose.auto", { kind: secKind })
                      : t(sec.encrypt && sec.sign ? "security.compose.both" : sec.encrypt ? "security.compose.encrypted" : "security.compose.signed", { kind: secKind })}
              </span>
              <button
                type="button"
                className="btn btn-ghost"
                onClick={() => sec.setMethod(sec.method === "smime" ? "pgp" : "smime")}
                title={t("security.compose.switchHint")}
              >
                {t("security.compose.use", { kind: t(`security.kind.${sec.method === "smime" ? "pgp" : "smime"}`) })}
              </button>
            </div>
          )}
        </div>

        <div className="mk-c-toolbar">
          <span className="mk-c-font">Inter · 14</span>
          {FMT.map(([icon, cmd, label]) => (
            <button key={cmd} type="button" className="mk-fmt" title={t(label)} onMouseDown={(e) => e.preventDefault()} onClick={() => exec(cmd)}>
              <i className={`ph ${icon}`} />
            </button>
          ))}
          {link && (
            <span className="mk-c-linkbox">
              <input
                className="input"
                autoFocus
                value={link.url}
                aria-label={t("mail.compose.linkPrompt")}
                onChange={(e) => setLink({ ...link, url: e.target.value })}
                onKeyDown={(e) => {
                  if (e.key === "Enter") {
                    e.preventDefault();
                    applyLink();
                  }
                  if (e.key === "Escape") setLink(null);
                }}
              />
              <button type="button" className="btn btn-primary" onClick={applyLink}>
                {t("mail.compose.insertLink")}
              </button>
            </span>
          )}
          <span className="mk-c-ai-wrap">
            <button
              type="button"
              className="mk-c-ai"
              aria-haspopup="menu"
              aria-expanded={aiMenu}
              disabled={!live || !!aiBusy}
              title={t("assistant.selectionHint")}
              onMouseDown={(e) => {
                e.preventDefault();
                saveSelection();
              }}
              onClick={() => setAiMenu((x) => !x)}
            >
              <i className={`ph ${aiBusy ? "ph-circle-notch mk-spin" : "ph-sparkle"}`} />
              {aiBusy ? t("assistant.working") : t("mail.compose.ai")}
            </button>
            {aiMenu && (
              <div className="mk-menu mk-c-ai-menu" role="menu">
                {(["rewrite", "shorter", "formal"] as const).map((m) => (
                  <button key={m} type="button" role="menuitem" className="mk-menu-item" onMouseDown={(e) => e.preventDefault()} onClick={() => void runAi(m)}>
                    {t(`assistant.actions.${m}`)}
                  </button>
                ))}
                <div className="mk-menu-sep" />
                <div className="mk-menu-label">{t("assistant.actions.translate")}</div>
                {LANGS.map((l) => (
                  <button key={l} type="button" role="menuitem" className="mk-menu-item" onMouseDown={(e) => e.preventDefault()} onClick={() => void runAi("translate", l)}>
                    {l}
                  </button>
                ))}
              </div>
            )}
            {aiUndo !== null && !aiBusy && (
              <button
                type="button"
                className="mk-link"
                onClick={() => {
                  if (body.current) body.current.innerHTML = aiUndo;
                  setAiUndo(null);
                  changed();
                }}
              >
                {t("assistant.undo")}
              </button>
            )}
          </span>
        </div>

        <div
          ref={body}
          className="mk-c-body"
          contentEditable
          suppressContentEditableWarning
          role="textbox"
          aria-multiline
          aria-label={t("mail.compose.body")}
          onInput={changed}
          onPaste={(e) => {
            // Paste as clean text by default (no remote styles or scripts from other pages).
            const html = e.clipboardData.getData("text/html");
            if (html) {
              e.preventDefault();
              document.execCommand("insertHTML", false, escapeHtml(e.clipboardData.getData("text/plain")).replace(/\n/g, "<br>"));
            }
          }}
        />

        {files.length > 0 && (
          <div className="mk-c-files">
            {files.map((f, i) => {
              const name = f.split(/[\\/]/).pop() ?? f;
              return (
                <div key={f + i} className="mk-c-file">
                  <i className={`ph ${fileIcon(name)}`} />
                  <span title={f}>{name}</span>
                  <button type="button" className="mk-icon" onClick={() => setFiles((x) => x.filter((_, j) => j !== i))}>
                    <i className="ph ph-x" />
                  </button>
                </div>
              );
            })}
          </div>
        )}

        {error && <div className="mk-c-error">{error}</div>}

        <div className="mk-c-foot">
          <div className="mk-send">
            <button type="button" className="mk-send-main" onClick={() => send()} title={t("mail.compose.sendShortcut")}>
              <i className="ph ph-paper-plane-tilt" />
              {t("mail.compose.send")}
            </button>
            <button type="button" className="mk-send-more" title={t("mail.compose.sendLater")} aria-expanded={laterOpen} onClick={() => setLaterOpen((o) => !o)}>
              <i className="ph ph-caret-down" />
            </button>
            {laterOpen && (
              <div className="mk-menu mk-later" role="menu">
                <div className="mk-menu-label">{t("mail.compose.sendLater")}</div>
                {laterPresets().map((p) => (
                  <button key={p.key} type="button" onClick={() => send(Math.floor(p.at.getTime() / 1000))}>
                    <i className="ph ph-clock" />
                    <span>{t(`mail.compose.later.${p.key}`)}</span>
                    <span className="mk-sugg-mail">{p.at.toLocaleString("en-GB", { weekday: "short", day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" })}</span>
                  </button>
                ))}
                <div className="mk-later-custom">
                  <input className="input" type="datetime-local" value={custom} onChange={(e) => setCustom(e.target.value)} aria-label={t("mail.compose.later.custom")} />
                  <button
                    type="button"
                    className="btn btn-primary"
                    disabled={!custom || new Date(custom).getTime() <= Date.now()}
                    onClick={() => send(Math.floor(new Date(custom).getTime() / 1000))}
                  >
                    {t("mail.compose.later.schedule")}
                  </button>
                </div>
              </div>
            )}
          </div>
          <span className="mk-c-tools">
            <span className="mk-tpl-wrap">
              <button
                type="button"
                className="mk-icon"
                title={t("mail.templates.title")}
                aria-haspopup="menu"
                aria-expanded={tplMenu}
                onMouseDown={(e) => e.stopPropagation()}
                onClick={() => setTplMenu((v) => !v)}
              >
                <i className="ph ph-file-text" />
              </button>
              {tplMenu && (
                <TemplatesMenu
                  current={() => ({ subject, html: body.current?.innerHTML ?? "", to, cc, attachments: files })}
                  onInsert={insertTemplate}
                  onClose={() => setTplMenu(false)}
                  onError={(e) => setError(e)}
                />
              )}
            </span>
            <button type="button" className="mk-icon" title={t("mail.compose.attach")} onClick={() => void attach()}>
              <i className="ph ph-paperclip" />
            </button>
            <button type="button" className="mk-icon" title={t("mail.compose.freeTimes")} disabled={!live} onClick={() => void insertFreeTimes()}>
              <i className="ph ph-calendar-plus" />
            </button>
            <button
              type="button"
              className="mk-icon"
              title={t("mail.compose.insertSignature")}
              onClick={async () => {
                const sig = await mail.signature(accountId);
                body.current?.focus();
                if (sig) document.execCommand("insertHTML", false, `<br>${sig}`);
                changed();
              }}
            >
              <i className="ph ph-signature" />
            </button>
            <button type="button" className="mk-icon" aria-pressed={sec.encrypt} title={t("security.compose.encryptTitle")} onClick={() => sec.setEncrypt(!sec.encrypt)}>
              <i className="ph ph-lock-key" />
            </button>
            <button type="button" className="mk-icon" aria-pressed={sec.sign} title={t("security.compose.signTitle")} onClick={() => sec.setSign(!sec.sign)}>
              <i className="ph ph-seal-check" />
            </button>
            <span className="mk-tpl-wrap">
              <button
                type="button"
                className="mk-icon"
                aria-pressed={votes.length > 0}
                title={votes.length ? `${t("mail.voting.title")}: ${votes.join(" · ")}` : t("mail.voting.title")}
                onMouseDown={(e) => e.stopPropagation()}
                onClick={() => setVoteMenu((v) => !v)}
              >
                <i className="ph ph-check-square-offset" />
              </button>
              {voteMenu && <VotingMenu value={votes} onChange={setVotes} onClose={() => setVoteMenu(false)} />}
            </span>
            <button type="button" className="mk-icon" aria-pressed={important} title={t("mail.compose.importance")} onClick={() => setImportant((v) => !v)}>
              <i className="ph ph-flag-pennant" />
            </button>
            <button type="button" className="mk-icon" aria-pressed={receipt} title={t("mail.compose.receipt")} onClick={() => setReceipt((v) => !v)}>
              <i className="ph ph-receipt" />
            </button>
            <button type="button" className="mk-icon" title={t("mail.compose.discard")} onClick={() => onClose("discard")}>
              <i className="ph ph-trash" />
            </button>
          </span>
        </div>
      </div>
    </div>
  );
}
