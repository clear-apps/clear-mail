import { useEffect, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { save } from "@tauri-apps/plugin-dialog";
import { live, mail, type Account, type MessageDetail, type MessageSummary, type SecurityInfo } from "./api";
import { SecurityBanner, secApi } from "./security";
import { VotingBar, voting } from "./voting";
import { PollCard } from "../calendar/polls";
import { displayName, fileIcon, fileSize, fullTime, initials, listTime, opensIn } from "./format";
import { MailBody, looksDesigned } from "./MailBody";
import { SnoozeMenu } from "./Pickers";
import { InviteCard } from "../calendar/InviteCard";
import { request } from "../shell/intents";
import { CategoryChips, CategorizeMenu, useCategories } from "./categories";

export type MailAction = "archive" | "trash" | "flag" | "unread" | "junk" | "notJunk" | "pin" | "move" | "snooze" | "unsnooze" | "task";

export type ReplyKind = "reply" | "replyAll" | "forward";

/** Reading pane (Mail 1a): action bar, subject + tags, sender row, body, attachment cards, quick reply bar. */
export function ReadingPane({
  detail,
  thread,
  accounts,
  loading,
  error,
  onReply,
  onAction,
  onSelect,
  banner,
  bubbles,
}: {
  /** Layout 1c: the conversation as chat bubbles (mine on the right). */
  bubbles?: boolean;
  /** Shown above the subject (layout 1b: decision banner and suggested replies). */
  banner?: ReactNode;
  detail: MessageDetail | null;
  thread: MessageSummary[];
  accounts: Account[];
  loading: boolean;
  error: string | null;
  onReply: (kind: ReplyKind) => void;
  onAction: (a: MailAction, until?: number) => void;
  onSelect: (id: number) => void;
}) {
  const { t } = useTranslation();
  const [remote, setRemote] = useState(false);
  const [paperOverride, setPaperOverride] = useState<boolean | null>(null);
  const [menu, setMenu] = useState(false);
  const [snooze, setSnooze] = useState(false);
  const [catMenu, setCatMenu] = useState(false);
  const [cats, reloadCats] = useCategories();
  const [localCats, setLocalCats] = useState<string[] | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [secOverride, setSecOverride] = useState<SecurityInfo | null>(null);

  useEffect(() => {
    setRemote(false);
    setSecOverride(null);
    setLocalCats(null);
    setPaperOverride(null);
    setNotice(null);
  }, [detail?.summary.id]);

  // S/MIME: ask the CA whether the signer's certificate was revoked, after the message is shown.
  useEffect(() => {
    const sec = detail?.security;
    if (!detail || !sec || sec.method !== "smime" || sec.signature !== "valid" || sec.revocation) return;
    let gone = false;
    const id = detail.summary.id;
    void secApi
      .revocation(id)
      .then((info) => !gone && info && setSecOverride(info))
      .catch(() => undefined);
    return () => {
      gone = true;
    };
  }, [detail]);

  useEffect(() => {
    if (!menu && !snooze && !catMenu) return;
    const close = () => {
      setMenu(false);
      setSnooze(false);
      setCatMenu(false);
    };
    window.addEventListener("click", close);
    return () => window.removeEventListener("click", close);
  }, [menu, snooze, catMenu]);

  if (!detail) {
    return (
      <div className="mk-reading mk-reading-empty">
        {loading ? <span>{t("mail.loading")}</span> : error ? <span className="mk-error">{error}</span> : (
          <>
            <i className="ph ph-envelope-simple-open" />
            <span>{t("mail.selectMessage")}</span>
          </>
        )}
      </div>
    );
  }

  const s = detail.summary;
  const me = accounts.find((a) => a.id === s.accountId);
  const toLine = (() => {
    const names = detail.to.map((a) => (me && a.email.toLowerCase() === me.email.toLowerCase() ? t("mail.you") : displayName(a)));
    let line = names.length ? `${t("mail.to")} ${names.join(", ")}` : "";
    if (detail.cc.length) line += ` · ${t("mail.cc")} ${detail.cc.map(displayName).join(", ")}`;
    return line;
  })();
  const paper = paperOverride ?? looksDesigned(detail.html);
  const a = detail.auth;
  // Same rule as the engine: DMARC failed, or SPF/DKIM failed without the other passing.
  const suspicious = !!a && (a.dmarc === "fail" || ((a.spf === "fail" || a.spf === "softfail") && a.dkim !== "pass") || (a.dkim === "fail" && a.spf !== "pass"));
  const myDomain = me?.email.split("@")[1]?.toLowerCase();
  const external = !!myDomain && !!s.from.email && s.from.email.split("@")[1]?.toLowerCase() !== myDomain;
  const others = thread.filter((m) => m.id !== s.id);

  const openAttachment = async (index: number) => {
    try {
      await mail.openAttachment(s.id, index);
    } catch (e) {
      setNotice(String(e) === "blocked-file-type" ? t("mail.attachment.blocked") : String(e));
    }
  };
  const saveAttachment = async (index: number, name: string) => {
    if (!live) return;
    const path = await save({ defaultPath: name });
    if (path) {
      try {
        await mail.saveAttachment(s.id, index, path);
        setNotice(t("mail.attachment.saved", { name }));
      } catch (e) {
        setNotice(String(e));
      }
    }
  };

  const actions: [string, string, () => void][] = [
    ["ph-arrow-bend-up-left", t("mail.actions.reply"), () => onReply("reply")],
    ["ph-arrow-bend-double-up-left", t("mail.actions.replyAll"), () => onReply("replyAll")],
    ["ph-arrow-bend-up-right", t("mail.actions.forward"), () => onReply("forward")],
  ];

  return (
    <div className="mk-reading">
      <div className="mk-actions">
        {actions.map(([icon, label, fn]) => (
          <button key={label} type="button" className="mk-action" onClick={fn}>
            <i className={`ph ${icon}`} />
            {label}
          </button>
        ))}
        <button
          type="button"
          className="mk-action"
          disabled={!detail}
          title={t("mail.actions.scheduleHint")}
          onClick={() => {
            if (!detail) return;
            // A meeting with everyone on the message (but me), titled after it.
            const mine = new Set(accounts.map((a) => a.email.toLowerCase()));
            const seen = new Set<string>();
            const people = [detail.summary.from, ...detail.to, ...detail.cc].filter((p) => {
              const k = p.email.toLowerCase();
              if (!k || mine.has(k) || seen.has(k)) return false;
              seen.add(k);
              return true;
            });
            request({ kind: "meet", attendees: people, title: detail.summary.subject.replace(/^((re|fwd?|aw|wg)\s*:\s*)+/i, "") });
          }}
        >
          <i className="ph ph-calendar-plus" />
          {t("mail.actions.schedule")}
        </button>
        <span className="mk-actions-right">
          <button type="button" className="mk-icon" title={t("mail.actions.archive")} onClick={() => onAction("archive")}>
            <i className="ph ph-archive" />
          </button>
          <button type="button" className="mk-icon" title={t("mail.actions.delete")} onClick={() => onAction("trash")}>
            <i className="ph ph-trash" />
          </button>
          <span className="mk-filter-wrap">
            <button
              type="button"
              className="mk-icon"
              title={t("categories.categorize")}
              onClick={(e) => {
                e.stopPropagation();
                setCatMenu((v) => !v);
                setMenu(false);
                setSnooze(false);
              }}
            >
              <i className="ph ph-tag" />
            </button>
            {catMenu && (
              <CategorizeMenu
                ids={[s.id]}
                current={localCats ?? s.categories}
                cats={cats}
                onDone={() => {
                  setCatMenu(false);
                  reloadCats();
                  void import("./api").then(({ mail }) => mail.message(s.id).then((d) => setLocalCats(d.summary.categories)));
                }}
              />
            )}
          </span>
          <span className="mk-filter-wrap">
            <button
              type="button"
              className="mk-icon"
              data-on={!!s.snoozedUntil}
              title={t("mail.snooze.title")}
              onClick={(e) => {
                e.stopPropagation();
                setSnooze((v) => !v);
                setMenu(false);
              }}
            >
              <i className="ph ph-clock" />
            </button>
            {snooze && (
              <SnoozeMenu
                onPick={(until) => {
                  setSnooze(false);
                  onAction("snooze", until);
                }}
              />
            )}
          </span>
          <button type="button" className="mk-icon" data-on={s.flagged} title={s.flagged ? t("mail.actions.unflag") : t("mail.actions.flag")} onClick={() => onAction("flag")}>
            <i className={`ph${s.flagged ? "-fill" : ""} ph-flag`} />
          </button>
          <span className="mk-filter-wrap">
            <button
              type="button"
              className="mk-icon"
              title={t("mail.actions.more")}
              onClick={(e) => {
                e.stopPropagation();
                setMenu((m) => !m);
              }}
            >
              <i className="ph ph-dots-three" />
            </button>
            {menu && (
              <div className="mk-menu mk-menu-right" role="menu">
                <button type="button" onClick={() => onAction("pin")}>
                  <i className="ph ph-push-pin" />
                  {s.pinned ? t("mail.actions.unpin") : t("mail.actions.pin")}
                </button>
                <button type="button" onClick={() => onAction("task")}>
                  <i className="ph ph-check-square" />
                  {t("tasks.createFromEmail")}
                </button>
                <button type="button" onClick={() => onAction("move")}>
                  <i className="ph ph-folder-simple-dashed" />
                  {t("mail.actions.move")}
                </button>
                {s.snoozedUntil && (
                  <button type="button" onClick={() => onAction("unsnooze")}>
                    <i className="ph ph-clock-counter-clockwise" />
                    {t("mail.snooze.cancel")}
                  </button>
                )}
                <button type="button" onClick={() => onAction("unread")}>
                  <i className="ph ph-envelope-simple" />
                  {t("mail.actions.markUnread")}
                </button>
                <button type="button" onClick={() => onAction("junk")}>
                  <i className="ph ph-warning-octagon" />
                  {t("mail.actions.junk")}
                </button>
                <button type="button" onClick={() => onAction("notJunk")}>
                  <i className="ph ph-tray" />
                  {t("mail.actions.notJunk")}
                </button>
                {me && s.from.email.toLowerCase() === me.email.toLowerCase() && (
                  <button
                    type="button"
                    onClick={() =>
                      void voting
                        .recall(s.id)
                        .then(() => setNotice(t("mail.recall.sent")))
                        .catch((e) => setNotice(String(e)))
                    }
                  >
                    <i className="ph ph-arrow-u-up-left" />
                    {t("mail.recall.action")}
                  </button>
                )}
                <button type="button" onClick={() => setPaperOverride(!paper)}>
                  <i className={`ph ${paper ? "ph-moon" : "ph-sun"}`} />
                  {paper ? t("mail.actions.themeBackground") : t("mail.actions.lightBackground")}
                </button>
              </div>
            )}
          </span>
        </span>
      </div>

      <div className="mk-reading-scroll">
        {banner}
        <div>
          <h1 className="mk-subject">{s.subject || t("mail.noSubject")}</h1>
          <div className="mk-tags">
            {s.threadCount > 1 && <span className="tag tag-neutral">{t("mail.messagesCount", { count: s.threadCount })}</span>}
            {s.isBulk && <span className="tag tag-neutral">{t("mail.tabs.other")}</span>}
            <CategoryChips keywords={localCats ?? s.categories} cats={cats} />
            {me && <span className="tag tag-accent">{me.email}</span>}
            {external && <span className="tag tag-outline">{t("mail.external")}</span>}
          </div>
        </div>

        {/* Clear Assistant thread summary (design 1a) appears here once the self-hosted Assistant is configured. */}

        {bubbles && others.length > 0 && (
          <div className="mk-bubbles">
            {[...others].sort((a, b) => a.date - b.date).map((m) => {
              const mine = accounts.some((a) => a.email.toLowerCase() === m.from.email.toLowerCase());
              return (
                <button key={m.id} type="button" className="mk-bubble" data-mine={mine} onClick={() => onSelect(m.id)}>
                  <span className="mk-avatar mk-avatar-sm">{initials(m.from)}</span>
                  <span className="mk-bubble-body">
                    <span className="mk-bubble-head">
                      <span className="mk-thread-from">{mine ? t("mail.you") : displayName(m.from)}</span>
                      <span className="mk-row-time">{listTime(m.date, t)}</span>
                    </span>
                    <span className="mk-bubble-text">{m.preview || m.subject}</span>
                  </span>
                </button>
              );
            })}
          </div>
        )}
        {!bubbles && others.length > 0 && (
          <div className="mk-thread">
            {others.map((m) => (
              <button key={m.id} type="button" className="mk-thread-row" onClick={() => onSelect(m.id)}>
                <span className="mk-avatar mk-avatar-sm">{initials(m.from)}</span>
                <span className="mk-thread-from">{displayName(m.from)}</span>
                <span className="mk-thread-text">{m.preview}</span>
                <span className="mk-row-time">{listTime(m.date, t)}</span>
              </button>
            ))}
          </div>
        )}

        {s.hasInvite && <InviteCard messageId={s.id} />}

        <div className="mk-sender">
          <div className="mk-avatar mk-avatar-lg">{initials(s.from)}</div>
          <div className="mk-sender-main">
            <div className="mk-sender-name">
              {displayName(s.from)} <span>{s.from.name ? s.from.email : ""}</span>
            </div>
            <div className="mk-sender-to">{toLine}</div>
          </div>
          <span className="mk-sender-time">{fullTime(s.date, t)}</span>
        </div>

        {(secOverride ?? detail.security) && (
          <SecurityBanner
            info={(secOverride ?? detail.security)!}
            onChanged={() => void mail.message(s.id).then((d) => setSecOverride(d.security))}
          />
        )}
        <VotingBar id={s.id} />
        <PollCard id={s.id} />
        {detail.rightsProtected && (
          <div className="mk-banner" role="note">
            <i className="ph ph-lock-key" />
            <span>{t("mail.rightsProtected")}</span>
          </div>
        )}
        {suspicious && (
          <div className="mk-banner mk-banner-danger" role="alert">
            <i className="ph ph-warning-octagon" />
            <span>{t("mail.suspicious", { domain: s.from.email.split("@")[1] ?? "" })}</span>
          </div>
        )}
        {detail.hasRemoteImages && !remote && (
          <div className="mk-banner">
            <i className="ph ph-shield-check" />
            <span>{t("mail.remoteBlocked")}</span>
            <button type="button" className="btn btn-ghost" onClick={() => setRemote(true)}>
              {t("mail.showPictures")}
            </button>
          </div>
        )}
        {detail.bodyPending && <div className="mk-banner"><i className="ph ph-cloud-slash" />{t("mail.bodyOffline")}</div>}
        {notice && (
          <div className="mk-banner">
            <i className="ph ph-info" />
            <span>{notice}</span>
            <button type="button" className="mk-icon" onClick={() => setNotice(null)}>
              <i className="ph ph-x" />
            </button>
          </div>
        )}

        <MailBody html={detail.html} text={detail.text} allowRemote={remote} paper={paper} />

        {detail.attachments.length > 0 && (
          <div className="mk-attachments">
            {detail.attachments.map((a) => {
              const app = opensIn(a.name);
              return (
                <div key={a.index} className="mk-attachment">
                  <i className={`ph ${fileIcon(a.name)}`} />
                  <div className="mk-attachment-main">
                    <div className="mk-attachment-name" title={a.name}>{a.name}</div>
                    <div className="mk-attachment-meta">
                      {fileSize(a.size)}
                      {app ? ` · ${t(`mail.attachment.opensIn.${app}`)}` : ""}
                    </div>
                  </div>
                  <button type="button" className="mk-link" title={t("mail.attachment.openTitle")} onClick={() => void openAttachment(a.index)}>
                    {t("mail.attachment.open")}
                  </button>
                  <button type="button" className="mk-icon" title={t("mail.attachment.save")} onClick={() => void saveAttachment(a.index, a.name)}>
                    <i className="ph ph-download-simple" />
                  </button>
                </div>
              );
            })}
          </div>
        )}
      </div>

      <button type="button" className="mk-quick-reply" onClick={() => onReply("reply")}>
        <i className="ph ph-arrow-bend-up-left" />
        <span>{t("mail.replyTo", { name: s.from.name ? s.from.name.split(" ")[0] : s.from.email })}</span>
      </button>
    </div>
  );
}
